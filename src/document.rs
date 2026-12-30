use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::{State, TITLEBAR_HEIGHT, file_name, scaled_titlebar_height};
use crate::blocks::{self, FenceKind};
use crate::code_lang::CodeLangPickerState;
use crate::doc_store::{
    BlockSlotSnapshot, BlockStore, ContentFingerprint, DocumentTextStats, FingerprintSnapshot,
    LineEnding, MetadataSparseDelta, MetadataSpliceDelta, ParsedRawBlockSlots,
    PendingMetadataDelta, ReconciledBlockStore, SearchableBlock, count_text_stats,
    fingerprint_str_with_ending,
};
use crate::find_replace::{FindReplaceState, MatchLocation, PreparedQuery};
use crate::format::{LinkPopoverState, rich_target_edit_mut, selection_range};
use crate::hit_test::{hit_test_rich_edit, rich_text_style_with_line_height};
use crate::i18n::{Language, strings};
use crate::rich_md::{
    EditorBlock, RichBlockKind, merge_rich_edits, new_rich_edit, split_rich_edit,
};
use crate::slash::{SlashCommand, active_slash_query};
use crate::table::{self, TableEditState};
use crate::ui::outline::OUTLINE_SCROLL_SPY_OFFSET;
use crate::{history, math, mermaid, selection};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use rune::{Align, Drag, Mark, MarkRange, Phase, RichStyle, TextEdit, Tx};
use rune_kit::Kit;

pub(crate) const COLLAPSED_CODE_HEIGHT: f32 = 176.0;
pub(crate) const COLLAPSE_LINE_COUNT: usize = 12;
pub(crate) const COLLAPSED_PREVIEW_LINES: usize = 14;
pub(crate) const INLINE_FINGERPRINT_MAX_BLOCKS: usize = 64;
pub(crate) const INLINE_FINGERPRINT_MAX_BYTES: usize = 8 * 1024;
pub(crate) const DIRTY_RECONCILE_DEBOUNCE_SECS: f64 = 0.35;
pub(crate) const DEFAULT_FRONTMATTER_TEMPLATE: &str = "title: Untitled\ndate: 2026-01-01";
pub(crate) const MAX_INCREMENTAL_SOURCE_WINDOW_BYTES: usize = 64 * 1024;
pub(crate) const MERMAID_PREVIEW_DEBOUNCE_SECS: f64 = 0.200;
pub(crate) const MATH_PREVIEW_DEBOUNCE_SECS: f64 = 0.200;
pub(crate) const SOURCE_METADATA_DEBOUNCE_SECS: f64 = 0.200;
pub(crate) const SPLIT_PREVIEW_DEBOUNCE_SECS: f64 = 0.200;
pub(crate) const SPLIT_SCROLL_LOCK_SECS: f64 = 0.150;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollOrigin {
    Source,
    Preview,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SplitScrollLock {
    pub(crate) origin: ScrollOrigin,
    pub(crate) expires_at: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MermaidPreviewDebounce {
    pub(crate) committed_rev: u64,
    pub(crate) due: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MathPreviewDebounce {
    pub(crate) committed_rev: u64,
    pub(crate) due: f64,
}

pub(crate) enum PreviewPasteOutcome {
    NotHandled,
    Applied,
    DeferredImageSave {
        target: crate::app::ImageSaveTarget,
        insert_offset: usize,
        doc_path: Option<PathBuf>,
        image: rune::clipboard::ClipboardImage,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    ExternalUrl(String),
    LocalMarkdown(PathBuf),
    LocalMarkdownHeading { path: PathBuf, heading: String },
    CreateMarkdown { path: PathBuf },
}

pub(crate) fn link_at_offset(edit: &TextEdit, offset: usize) -> Option<&str> {
    edit.marks().iter().find_map(|m| match &m.mark {
        Mark::Link(url) if m.range().contains(&offset) => Some(url.as_str()),
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkTargetError {
    Empty,
    InvalidCharacters,
    UnsupportedScheme(String),
    MissingScheme,
    RelativeRequiresSavedDocument,
    MissingRelativeMarkdown(String),
    UnsupportedTarget,
}

fn looks_like_bare_host(path_part: &str) -> bool {
    if path_part.starts_with('.') || path_part.contains(char::is_whitespace) {
        return false;
    }
    let first_seg = path_part.split('/').next().unwrap_or("");
    if first_seg.is_empty() {
        return false;
    }
    if first_seg.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some((host_head, tld)) = first_seg.rsplit_once('.') else {
        return false;
    };
    if host_head.is_empty()
        || tld.len() < 2
        || !tld.chars().all(|c| c.is_ascii_alphabetic())
        || !first_seg.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
    {
        return false;
    }
    const LOCAL_FILE_EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "pdf", "txt", "csv", "json",
        "xml", "yaml", "yml", "toml", "zip", "tar", "gz", "mp4", "mp3", "wav", "docx", "xlsx",
        "pptx",
    ];
    !LOCAL_FILE_EXTS
        .iter()
        .any(|ext| tld.eq_ignore_ascii_case(ext))
}

#[cfg(test)]
pub(crate) fn resolve_link_target_result(
    raw_url: &str,
    active_doc_path: Option<&Path>,
) -> Result<LinkTarget, LinkTargetError> {
    resolve_link_target_in_workspace_result(raw_url, active_doc_path, None, None, &[])
}

#[cfg(test)]
pub(crate) fn resolve_link_target_in_workspace(
    raw_url: &str,
    active_doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
    workspace_notes: &[crate::wikilink::WorkspaceNote],
) -> Option<LinkTarget> {
    resolve_link_target_in_workspace_result(
        raw_url,
        active_doc_path,
        workspace_root,
        workspace_root_canonical,
        workspace_notes,
    )
    .ok()
}

pub(crate) fn resolve_link_target_in_workspace_result(
    raw_url: &str,
    active_doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
    workspace_notes: &[crate::wikilink::WorkspaceNote],
) -> Result<LinkTarget, LinkTargetError> {
    if let Some(wiki_raw) = crate::rich_md::decode_wikilink_url(raw_url) {
        return resolve_wikilink_target_result(
            wiki_raw,
            active_doc_path,
            workspace_root,
            workspace_root_canonical,
            workspace_notes,
        );
    }
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(LinkTargetError::Empty);
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(LinkTargetError::InvalidCharacters);
    }
    let prefix = match trimmed.find(['/', '?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if let Some(colon_idx) = prefix.find(':') {
        let scheme = &prefix[..colon_idx];
        if scheme.eq_ignore_ascii_case("http")
            || scheme.eq_ignore_ascii_case("https")
            || scheme.eq_ignore_ascii_case("mailto")
        {
            return Ok(LinkTarget::ExternalUrl(trimmed.to_owned()));
        }
        let port = &prefix[colon_idx + 1..];
        if !scheme.is_empty()
            && !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
            && (scheme.eq_ignore_ascii_case("localhost") || looks_like_bare_host(scheme))
        {
            return Err(LinkTargetError::MissingScheme);
        }
        return Err(LinkTargetError::UnsupportedScheme(
            scheme.to_ascii_lowercase(),
        ));
    }
    let path_part = match trimmed.find(['?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if path_part.is_empty() {
        return Err(LinkTargetError::UnsupportedTarget);
    }
    if path_part.starts_with("//") {
        return Err(LinkTargetError::MissingScheme);
    }
    let rel_path = Path::new(path_part);
    if rel_path.is_absolute() {
        return Err(LinkTargetError::UnsupportedTarget);
    }
    let is_markdown = rel_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));
    if !is_markdown {
        if let Some(base_dir) = active_doc_path.and_then(Path::parent)
            && base_dir.join(rel_path).is_file()
        {
            return Err(LinkTargetError::UnsupportedTarget);
        }
        if looks_like_bare_host(path_part) {
            return Err(LinkTargetError::MissingScheme);
        }
        return Err(LinkTargetError::UnsupportedTarget);
    }
    let Some(base_dir) = active_doc_path.and_then(Path::parent) else {
        return Err(LinkTargetError::RelativeRequiresSavedDocument);
    };
    let resolved = base_dir.join(rel_path);
    if !resolved.is_file() {
        return Err(LinkTargetError::MissingRelativeMarkdown(
            path_part.to_owned(),
        ));
    }
    let canonical = crate::windows::canonicalize_path(&resolved).unwrap_or(resolved);
    Ok(LinkTarget::LocalMarkdown(canonical))
}

#[cfg(test)]
pub(crate) fn resolve_link_target(
    raw_url: &str,
    active_doc_path: Option<&Path>,
) -> Option<LinkTarget> {
    resolve_link_target_result(raw_url, active_doc_path).ok()
}

fn deepest_existing_ancestor_within_root(path: &Path, allowed_root: &Path) -> bool {
    let mut cursor = Some(path);
    while let Some(dir) = cursor {
        match std::fs::symlink_metadata(dir) {
            Ok(_) => {
                return crate::windows::canonicalize_path(dir)
                    .is_some_and(|canon| canon.starts_with(allowed_root));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cursor = dir.parent().filter(|p| !p.as_os_str().is_empty());
            }
            Err(_) => return false,
        }
    }
    false
}

fn resolve_wikilink_containment_root(
    base_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
) -> Option<PathBuf> {
    if workspace_root_canonical.is_some() || workspace_root.is_some() {
        workspace_root_canonical
            .map(Path::to_path_buf)
            .or_else(|| workspace_root.and_then(crate::windows::canonicalize_path))
    } else {
        base_dir.and_then(crate::windows::canonicalize_path)
    }
}

fn resolve_wikilink_target_result(
    wiki_raw: &str,
    active_doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
    workspace_notes: &[crate::wikilink::WorkspaceNote],
) -> Result<LinkTarget, LinkTargetError> {
    let trimmed = wiki_raw.trim();
    if trimmed.is_empty() {
        return Err(LinkTargetError::Empty);
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(LinkTargetError::InvalidCharacters);
    }
    let (target_part, heading) = crate::wikilink::split_target_and_heading(trimmed);
    if target_part.is_empty() {
        let Some(heading) = heading else {
            return Err(LinkTargetError::UnsupportedTarget);
        };
        let Some(active) = active_doc_path else {
            return Err(LinkTargetError::RelativeRequiresSavedDocument);
        };
        let canonical =
            crate::windows::canonicalize_path(active).unwrap_or_else(|| active.to_path_buf());
        return Ok(LinkTarget::LocalMarkdownHeading {
            path: canonical,
            heading: heading.to_owned(),
        });
    }
    if !crate::wikilink::is_safe_relative_target(target_part) {
        return Err(LinkTargetError::UnsupportedTarget);
    }

    if let Some(found) = crate::wikilink::resolve_wikilink_to_canonical(
        trimmed,
        active_doc_path,
        workspace_root,
        workspace_root_canonical,
        workspace_notes,
    ) {
        return if let Some(h) = heading {
            Ok(LinkTarget::LocalMarkdownHeading {
                path: found,
                heading: h.to_owned(),
            })
        } else {
            Ok(LinkTarget::LocalMarkdown(found))
        };
    }

    // Target does not exist yet: prepare a safe click-to-create path in the active directory
    // or workspace root, ensuring it cannot escape the workspace root.
    let Some(base_dir) = active_doc_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .or(workspace_root)
    else {
        return Err(LinkTargetError::RelativeRequiresSavedDocument);
    };
    let rel_with_ext = if crate::folder_tree::is_markdown_file(Path::new(target_part)) {
        target_part.to_owned()
    } else {
        format!("{target_part}.md")
    };
    let candidate = base_dir.join(rel_with_ext);
    let Some(allowed_root) =
        resolve_wikilink_containment_root(Some(base_dir), workspace_root, workspace_root_canonical)
    else {
        return Err(LinkTargetError::UnsupportedTarget);
    };
    if workspace_root_canonical.is_some() || workspace_root.is_some() {
        let Some(base_c) = crate::windows::canonicalize_path(base_dir) else {
            return Err(LinkTargetError::UnsupportedTarget);
        };
        if !base_c.starts_with(&allowed_root) {
            return Err(LinkTargetError::UnsupportedTarget);
        }
    }
    match std::fs::symlink_metadata(&candidate) {
        Ok(_) => return Err(LinkTargetError::UnsupportedTarget),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(LinkTargetError::UnsupportedTarget),
    }
    if !deepest_existing_ancestor_within_root(&candidate, &allowed_root) {
        return Err(LinkTargetError::UnsupportedTarget);
    }
    Ok(LinkTarget::CreateMarkdown { path: candidate })
}

pub(crate) fn open_link(s: &mut State, raw_url: &str, tx: &mut Tx) -> bool {
    let active_path = s
        .active_document()
        .and_then(OpenDocument::path)
        .map(Path::to_path_buf);
    let workspace_root = s.folder_tree.root.clone();
    let workspace_root_canon = s.folder_tree.root_canonical.clone();
    let target = match resolve_link_target_in_workspace_result(
        raw_url,
        active_path.as_deref(),
        workspace_root.as_deref(),
        workspace_root_canon.as_deref(),
        &s.folder_tree.link_index.notes,
    ) {
        Ok(target) => target,
        Err(reason) => {
            if let Some(doc) = s.active_document_mut() {
                doc.notice = Some(DocumentNotice::LinkOpenFailed {
                    url: raw_url.trim().to_owned(),
                    reason,
                });
            }
            return false;
        }
    };
    match target {
        LinkTarget::ExternalUrl(url) => {
            let _ = tx.open_url(&url);
            true
        }
        LinkTarget::LocalMarkdown(path) => {
            crate::windows::handle_open_files(s, &[path], tx);
            true
        }
        LinkTarget::LocalMarkdownHeading { path, heading } => {
            s.open_heading_link(&path, heading, tx);
            true
        }
        LinkTarget::CreateMarkdown { path } => {
            let set_failed_notice = |s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.notice = Some(DocumentNotice::LinkOpenFailed {
                        url: raw_url.trim().to_owned(),
                        reason: LinkTargetError::UnsupportedTarget,
                    });
                }
            };
            let base_dir = active_path
                .as_deref()
                .and_then(Path::parent)
                .filter(|p| !p.as_os_str().is_empty());
            let Some(allowed_root) = resolve_wikilink_containment_root(
                base_dir,
                workspace_root.as_deref(),
                workspace_root_canon.as_deref(),
            ) else {
                set_failed_notice(s);
                return false;
            };
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                if !deepest_existing_ancestor_within_root(parent, &allowed_root) {
                    set_failed_notice(s);
                    return false;
                }
                if std::fs::create_dir_all(parent).is_err() {
                    return false;
                }
                if !crate::windows::canonicalize_path(parent)
                    .is_some_and(|parent_c| parent_c.starts_with(&allowed_root))
                {
                    set_failed_notice(s);
                    return false;
                }
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !crate::windows::canonicalize_path(&path)
                        .is_some_and(|canon| canon.starts_with(&allowed_root))
                    {
                        set_failed_notice(s);
                        return false;
                    }
                }
                Err(_) => return false,
            }
            s.refresh_folder_tree();
            s.refresh_link_index_for_file(&path);
            crate::windows::handle_open_files(s, &[path], tx);
            true
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocumentMode {
    Preview,
    Source,
    Split,
}

impl DocumentMode {
    #[inline]
    pub(crate) const fn uses_source_buffer(self) -> bool {
        matches!(self, Self::Source | Self::Split)
    }

    #[inline]
    pub(crate) const fn shows_preview(self) -> bool {
        matches!(self, Self::Preview | Self::Split)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryDirection {
    Undo,
    Redo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocumentOrigin {
    Untitled,
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Heading {
    pub(crate) level: usize,
    pub(crate) text: String,
    pub(crate) offset: usize,
    pub(crate) key: String,
    pub(crate) block_id: u64,
    pub(crate) block_index: usize,
}

fn headings_identity_equal(a: &[Heading], b: &[Heading]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(lhs, rhs)| {
            lhs.level == rhs.level
                && lhs.text == rhs.text
                && lhs.block_id == rhs.block_id
                && lhs.key == rhs.key
        })
}

pub(crate) struct ParsedHeading {
    pub(crate) level: usize,
    pub(crate) text: String,
    pub(crate) offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImageEditorField {
    Alt,
    Url,
}

#[derive(Clone, Debug)]
pub(crate) struct ImageBlockEditorState {
    pub(crate) block_id: u64,
    pub(crate) alt_edit: TextEdit,
    pub(crate) url_edit: TextEdit,
    pub(crate) active_field: ImageEditorField,
    pub(crate) before_snapshot: Option<(usize, EditorBlock, Option<history::FocusAnchor>, u64)>,
}

#[derive(Clone, Debug)]
pub(crate) struct BlockDragState {
    pub(crate) from: usize,
    pub(crate) origin_y: f32,
    pub(crate) target_slot: usize,
    pub(crate) moved: bool,
}

const SOURCE_WINDOW_GUARD_BYTES: usize = 512;
const SOURCE_WINDOW_LINE_EXPAND_CAP: usize = 4096;
const SOURCE_WINDOW_VERIFY_GUARD_BYTES: usize = 64;
const SOURCE_WINDOW_SMALL_DOC_BYTES: usize = SOURCE_WINDOW_LINE_EXPAND_CAP * 2;

pub(crate) struct SourceSnapshot {
    pub(crate) window: String,
    pub(crate) window_start: usize,
    pub(crate) before_len: usize,
    pub(crate) prefix_guard_len: usize,
    pub(crate) suffix_guard_len: usize,
    pub(crate) anchor: usize,
    pub(crate) caret: usize,
    pub(crate) rev: u64,
}

impl SourceSnapshot {
    fn capture(text: &str, anchor: usize, focus: usize, rev: u64) -> Self {
        let before_len = text.len();
        let anchor_clamped = anchor.min(before_len);
        let caret = focus.min(before_len);
        if before_len <= SOURCE_WINDOW_SMALL_DOC_BYTES {
            return Self {
                window: text.to_owned(),
                window_start: 0,
                before_len,
                prefix_guard_len: 0,
                suffix_guard_len: 0,
                anchor: anchor_clamped,
                caret,
                rev,
            };
        }

        let sel_start = text.floor_char_boundary(anchor.min(focus));
        let sel_end = text.ceil_char_boundary(anchor.max(focus));
        let bytes = text.as_bytes();

        let min_start = sel_start.saturating_sub(SOURCE_WINDOW_LINE_EXPAND_CAP);
        let guard_start = sel_start.saturating_sub(SOURCE_WINDOW_GUARD_BYTES);
        let line_start = if guard_start == 0 {
            0
        } else if let Some(rel) = bytes[min_start..guard_start]
            .iter()
            .rposition(|&b| b == b'\n')
        {
            min_start + rel + 1
        } else {
            text.floor_char_boundary(min_start)
        };
        let window_start =
            text.floor_char_boundary(line_start.saturating_sub(SOURCE_WINDOW_VERIFY_GUARD_BYTES));
        let prefix_guard_len = if window_start == 0 {
            0
        } else {
            line_start - window_start
        };

        let max_end = sel_end
            .saturating_add(SOURCE_WINDOW_LINE_EXPAND_CAP)
            .min(before_len);
        let guard_end = sel_end
            .saturating_add(SOURCE_WINDOW_GUARD_BYTES)
            .min(before_len);
        let line_end = if guard_end == before_len {
            before_len
        } else if let Some(rel) = bytes[guard_end..max_end].iter().position(|&b| b == b'\n') {
            guard_end + rel + 1
        } else {
            text.ceil_char_boundary(max_end)
        };
        let window_end =
            text.ceil_char_boundary(line_end.saturating_add(SOURCE_WINDOW_VERIFY_GUARD_BYTES));
        let suffix_guard_len = if window_end == before_len {
            0
        } else {
            window_end - line_end
        };

        Self {
            window: text[window_start..window_end].to_owned(),
            window_start,
            before_len,
            prefix_guard_len,
            suffix_guard_len,
            anchor: anchor_clamped,
            caret,
            rev,
        }
    }

    fn contains_selection_with_margin(&self, sel_start: usize, sel_end: usize) -> bool {
        let window_end = self.window_start + self.window.len();
        let left_ok = self.window_start == 0
            || sel_start
                >= self
                    .window_start
                    .saturating_add(self.prefix_guard_len)
                    .saturating_add(SOURCE_WINDOW_GUARD_BYTES);
        let right_ok = window_end == self.before_len
            || sel_end.saturating_add(SOURCE_WINDOW_GUARD_BYTES)
                <= window_end.saturating_sub(self.suffix_guard_len);
        left_ok && right_ok
    }
}

#[derive(Clone, Debug)]
pub(crate) enum PendingEditTarget {
    Rich {
        kind: RichBlockKind,
        text: String,
        marks: Vec<MarkRange>,
        caret: usize,
    },
    Code {
        text: String,
        caret: usize,
    },
    Frontmatter {
        text: String,
        caret: usize,
    },
    MathBlock {
        text: String,
        caret: usize,
    },
    FootnoteDef {
        text: String,
        marks: Vec<MarkRange>,
        caret: usize,
    },
    TableCell {
        cell: (usize, usize),
        edit: Box<TextEdit>,
        caret: usize,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct PendingEditSnapshot {
    pub(crate) block_id: u64,
    pub(crate) target: PendingEditTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CachedImageBlock {
    pub(crate) block_index: usize,
    pub(crate) block_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImageResolvePolicyKey {
    allow_http: bool,
    #[cfg(test)]
    allow_loopback: bool,
}

impl From<&crate::image_loader::RemoteImagePolicy> for ImageResolvePolicyKey {
    fn from(policy: &crate::image_loader::RemoteImagePolicy) -> Self {
        Self {
            allow_http: policy.allow_http,
            #[cfg(test)]
            allow_loopback: policy.allow_loopback,
        }
    }
}

struct CachedImageKeyIndex {
    doc_path: Option<PathBuf>,
    policy: ImageResolvePolicyKey,
    by_key: HashMap<crate::image_loader::ImageSourceKey, Vec<u64>>,
}

/// Recomputes `row_offsets` from `start` while preserving the `row_heights.len() + 1`
/// sentinel invariant (`row_offsets[0] == 0.0` and `row_offsets[len] == sum(row_heights)`).
pub(crate) fn recompute_row_offsets_from(
    row_offsets: &mut Vec<f32>,
    row_heights: &[f32],
    start: usize,
) {
    let len = row_heights.len();
    let expected_len = len + 1;
    let start = if row_offsets.len() <= start || row_offsets.first().copied() != Some(0.0) {
        0
    } else {
        start.min(len)
    };
    row_offsets.resize(expected_len, 0.0);
    if start == 0 {
        row_offsets[0] = 0.0;
    }
    let mut acc = row_offsets[start];
    for (idx, &h) in row_heights.iter().enumerate().skip(start) {
        acc += h;
        row_offsets[idx + 1] = acc;
    }
}

#[derive(Clone, Copy)]
struct EditCommitContext {
    index: usize,
    block_id: u64,
    before_rev: u64,
    after_rev: u64,
    coalesce: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlainEditBlockKind {
    Code,
    Frontmatter,
    MathBlock,
}

impl PlainEditBlockKind {
    fn focus_anchor(self, block_id: u64, caret: usize) -> history::FocusAnchor {
        match self {
            Self::Code => history::FocusAnchor::Code { block_id, caret },
            Self::Frontmatter => history::FocusAnchor::Frontmatter { block_id, caret },
            Self::MathBlock => history::FocusAnchor::MathBlock { block_id, caret },
        }
    }

    fn pending_target(self, text: String, caret: usize) -> PendingEditTarget {
        match self {
            Self::Code => PendingEditTarget::Code { text, caret },
            Self::Frontmatter => PendingEditTarget::Frontmatter { text, caret },
            Self::MathBlock => PendingEditTarget::MathBlock { text, caret },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RichEditBlockKind {
    Rich,
    FootnoteDef,
}

impl RichEditBlockKind {
    fn focus_anchor(self, block_id: u64, caret: usize) -> history::FocusAnchor {
        match self {
            Self::Rich => history::FocusAnchor::Rich { block_id, caret },
            Self::FootnoteDef => history::FocusAnchor::FootnoteDef { block_id, caret },
        }
    }
}

struct RichEditSnapshotState<'a> {
    text: &'a mut String,
    marks: &'a mut Vec<MarkRange>,
    caret: &'a mut usize,
}

fn clamped_caret_and_focus(
    edit: &TextEdit,
    build_focus: impl FnOnce(usize) -> history::FocusAnchor,
) -> (usize, Option<history::FocusAnchor>) {
    let caret = edit.focus.min(edit.text.len());
    (caret, Some(build_focus(caret)))
}

fn reset_pending_edit_snapshot(
    pending: &mut Option<PendingEditSnapshot>,
    next: Option<(u64, PendingEditTarget)>,
) {
    *pending = next.map(|(block_id, target)| PendingEditSnapshot { block_id, target });
}

fn commit_plain_block_edit(
    ctx: EditCommitContext,
    kind: PlainEditBlockKind,
    edit: &TextEdit,
    pending: &mut Option<PendingEditSnapshot>,
    history: &mut history::DocumentHistory,
) {
    let (after_caret, after_focus) =
        clamped_caret_and_focus(edit, |caret| kind.focus_anchor(ctx.block_id, caret));
    let matched = match pending {
        Some(PendingEditSnapshot {
            block_id: snap_id,
            target,
        }) if *snap_id == ctx.block_id => match (kind, target) {
            (
                PlainEditBlockKind::Code,
                PendingEditTarget::Code {
                    text: before_text,
                    caret: before_caret,
                },
            )
            | (
                PlainEditBlockKind::Frontmatter,
                PendingEditTarget::Frontmatter {
                    text: before_text,
                    caret: before_caret,
                },
            )
            | (
                PlainEditBlockKind::MathBlock,
                PendingEditTarget::MathBlock {
                    text: before_text,
                    caret: before_caret,
                },
            ) => Some((before_text, before_caret)),
            _ => None,
        },
        _ => None,
    };

    if let Some((before_text, before_caret)) = matched {
        let (start, removed, inserted) = history::diff_source_text(before_text, &edit.text);
        if !removed.is_empty() || !inserted.is_empty() {
            before_text.replace_range(start..start + removed.len(), &inserted);
            history.push(history::HistoryEntry {
                before_rev: ctx.before_rev,
                after_rev: ctx.after_rev,
                op: history::HistoryOp::CodeText {
                    index: ctx.index,
                    block_id: ctx.block_id,
                    start,
                    removed,
                    inserted,
                },
                before_focus: Some(kind.focus_anchor(ctx.block_id, *before_caret)),
                after_focus,
                coalesce_key: ctx.coalesce.then_some(ctx.block_id),
                timestamp_ms: now_ms(),
            });
        }
        *before_caret = after_caret;
    } else {
        reset_pending_edit_snapshot(
            pending,
            Some((
                ctx.block_id,
                kind.pending_target(edit.text.clone(), after_caret),
            )),
        );
    }
}

fn commit_rich_text_edit(
    ctx: EditCommitContext,
    kind: RichEditBlockKind,
    edit: &TextEdit,
    before: RichEditSnapshotState<'_>,
    after_caret: usize,
    history: &mut history::DocumentHistory,
) {
    let (start, removed, inserted) = history::diff_source_text(before.text, &edit.text);
    let marks_changed = before.marks.as_slice() != edit.marks();
    if !removed.is_empty() || !inserted.is_empty() || marks_changed {
        before
            .text
            .replace_range(start..start + removed.len(), &inserted);
        let marks = if marks_changed {
            let prev = std::mem::replace(before.marks, edit.marks().to_vec());
            Some((prev, before.marks.clone()))
        } else {
            None
        };
        history.push(history::HistoryEntry {
            before_rev: ctx.before_rev,
            after_rev: ctx.after_rev,
            op: history::HistoryOp::RichText {
                index: ctx.index,
                block_id: ctx.block_id,
                start,
                removed,
                inserted,
                marks,
            },
            before_focus: Some(kind.focus_anchor(ctx.block_id, *before.caret)),
            after_focus: Some(kind.focus_anchor(ctx.block_id, after_caret)),
            coalesce_key: ctx.coalesce.then_some(ctx.block_id),
            timestamp_ms: now_ms(),
        });
    }
    *before.caret = after_caret;
}

pub(crate) struct BlockMetadata {
    pub(crate) headings: Vec<Heading>,
    pub(crate) heading_keys: HashSet<String>,
    pub(crate) row_keys: Vec<String>,
    pub(crate) ordered_nums: Vec<Option<usize>>,
    pub(crate) code_indices: Vec<Option<usize>>,
    pub(crate) image_blocks: Vec<CachedImageBlock>,
    pub(crate) row_heights: Vec<f32>,
    pub(crate) row_offsets: Vec<f32>,
    pub(crate) block_text_stats: Vec<DocumentTextStats>,
    pub(crate) total_text_stats: DocumentTextStats,
}

pub(crate) fn compute_block_metadata(blocks: &BlockStore, scale: f32) -> BlockMetadata {
    compute_block_metadata_with_layout(
        blocks,
        scale,
        crate::settings::ProseWidth::Standard,
        crate::settings::LINE_HEIGHT_DEFAULT,
    )
}

pub(crate) fn compute_block_metadata_with_layout(
    blocks: &BlockStore,
    scale: f32,
    prose_width: crate::settings::ProseWidth,
    line_height: f32,
) -> BlockMetadata {
    compute_block_metadata_internal(blocks, scale, prose_width, line_height, true)
}

fn compute_block_metadata_without_row_layout(blocks: &BlockStore) -> BlockMetadata {
    compute_block_metadata_internal(
        blocks,
        1.0,
        crate::settings::ProseWidth::Standard,
        crate::settings::LINE_HEIGHT_DEFAULT,
        false,
    )
}

fn compute_block_metadata_internal(
    blocks: &BlockStore,
    scale: f32,
    prose_width: crate::settings::ProseWidth,
    line_height: f32,
    include_row_layout: bool,
) -> BlockMetadata {
    let len = blocks.len();
    let mut occurrences: HashMap<(usize, u64), usize> = HashMap::new();
    let mut headings = Vec::new();
    let mut heading_keys = HashSet::new();
    let mut row_keys = Vec::with_capacity(len);
    let mut code_indices = Vec::with_capacity(len);
    let mut image_blocks = Vec::new();
    let mut code_counter = 0usize;

    for idx in 0..len {
        if let Some((id, level, heading_text)) = blocks.heading_info_at(idx) {
            let digest = fnv1a(heading_text);
            let occ = occurrences.entry((level, digest)).or_insert(0);
            let key = format!("h{level}-{digest:016x}-{occ}");
            *occ += 1;
            heading_keys.insert(key.clone());
            headings.push(Heading {
                level,
                text: heading_text.to_owned(),
                offset: 0,
                key: key.clone(),
                block_id: id,
                block_index: idx,
            });
            row_keys.push(key);
            code_indices.push(None);
        } else if blocks.is_code_at(idx) {
            let id = blocks.id_at(idx).unwrap_or(0);
            row_keys.push(format!("doc-block-{id}"));
            code_indices.push(Some(code_counter));
            code_counter += 1;
        } else {
            if let Some((block_id, _, _)) = blocks.image_info_at(idx) {
                image_blocks.push(CachedImageBlock {
                    block_index: idx,
                    block_id,
                });
            }
            let id = blocks.id_at(idx).unwrap_or(0);
            row_keys.push(format!("doc-block-{id}"));
            code_indices.push(None);
        }
    }

    let ordered_nums = blocks.compute_ordered_numbers();
    let (row_heights, row_offsets) = if include_row_layout {
        let row_heights = blocks.all_row_heights_with_layout(scale, prose_width, line_height);
        let mut row_offsets = Vec::with_capacity(row_heights.len() + 1);
        recompute_row_offsets_from(&mut row_offsets, &row_heights, 0);
        (row_heights, row_offsets)
    } else {
        (Vec::new(), Vec::new())
    };
    let (block_text_stats, total_text_stats) = blocks.all_block_text_stats();

    BlockMetadata {
        headings,
        heading_keys,
        row_keys,
        ordered_nums,
        code_indices,
        image_blocks,
        row_heights,
        row_offsets,
        block_text_stats,
        total_text_stats,
    }
}

pub(crate) struct RetiredReloadData {
    _blocks: BlockStore,
    _headings: Vec<Heading>,
    _heading_keys: HashSet<String>,
    _row_keys: Vec<String>,
    _ordered_nums: Vec<Option<usize>>,
    _code_indices: Vec<Option<usize>>,
    _image_blocks: Vec<CachedImageBlock>,
    _row_heights: Vec<f32>,
    _row_offsets: Vec<f32>,
    _block_text_stats: Vec<DocumentTextStats>,
}

pub(crate) enum PreparedReloadBody {
    Source {
        edit: Box<TextEdit>,
    },
    Preview {
        blocks: Box<BlockStore>,
        next_block_id: u64,
        metadata: Box<BlockMetadata>,
        text_scale: f32,
    },
    Split {
        edit: Box<TextEdit>,
        blocks: Box<BlockStore>,
        next_block_id: u64,
        metadata: Box<BlockMetadata>,
        text_scale: f32,
    },
}

pub(crate) const DISK_METADATA_RECENCY_GUARD: std::time::Duration =
    std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DiskMetadata {
    pub(crate) len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
}

impl DiskMetadata {
    pub(crate) fn from_fs(meta: &std::fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }

    pub(crate) fn read_path(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().as_ref().map(Self::from_fs)
    }

    pub(crate) fn matches_outside_recency_guard(
        self,
        expected: Self,
        now: std::time::SystemTime,
    ) -> bool {
        if self != expected {
            return false;
        }
        let Some(modified) = self.modified else {
            return false;
        };
        now.duration_since(modified)
            .is_ok_and(|age| age >= DISK_METADATA_RECENCY_GUARD)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiskFingerprintCheck {
    Missing,
    UnchangedMetadata(DiskMetadata),
    Hashed {
        fingerprint: ContentFingerprint,
        metadata: DiskMetadata,
    },
}

#[cfg(test)]
thread_local! {
    static DISK_FINGERPRINT_READ_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn disk_fingerprint_read_count_on_current_thread() -> usize {
    DISK_FINGERPRINT_READ_COUNT.with(std::cell::Cell::get)
}

pub(crate) fn check_disk_fingerprint_or_metadata(
    path: &Path,
    expected_metadata: Option<DiskMetadata>,
) -> std::io::Result<DiskFingerprintCheck> {
    check_disk_fingerprint_or_metadata_at(path, expected_metadata, std::time::SystemTime::now())
}

pub(crate) fn check_disk_fingerprint_or_metadata_at(
    path: &Path,
    expected_metadata: Option<DiskMetadata>,
    now: std::time::SystemTime,
) -> std::io::Result<DiskFingerprintCheck> {
    if let Some(expected) = expected_metadata {
        match std::fs::metadata(path) {
            Ok(meta) => {
                let current = DiskMetadata::from_fs(&meta);
                if current.matches_outside_recency_guard(expected, now) {
                    return Ok(DiskFingerprintCheck::UnchangedMetadata(current));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DiskFingerprintCheck::Missing);
            }
            Err(err) => return Err(err),
        }
    }
    match read_disk_fingerprint_and_metadata(path)? {
        Some((fingerprint, metadata)) => Ok(DiskFingerprintCheck::Hashed {
            fingerprint,
            metadata,
        }),
        None => Ok(DiskFingerprintCheck::Missing),
    }
}

pub(crate) fn read_disk_fingerprint_and_metadata(
    path: &Path,
) -> std::io::Result<Option<(ContentFingerprint, DiskMetadata)>> {
    use std::io::Read;

    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    #[cfg(test)]
    DISK_FINGERPRINT_READ_COUNT.with(|c| c.set(c.get() + 1));
    let meta = DiskMetadata::from_fs(&file.metadata()?);
    let mut hasher = crate::doc_store::FingerprintHasher::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(Some((hasher.finish(), meta)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocumentNotice {
    ExternalChange {
        disk_fingerprint: ContentFingerprint,
        disk_metadata: Option<DiskMetadata>,
    },
    ReloadSkipped,
    DetachedDuplicate {
        original_path: PathBuf,
    },
    LinkOpenFailed {
        url: String,
        reason: LinkTargetError,
    },
    FootnoteDefNotFound {
        label: String,
    },
    FootnoteRefNotFound {
        label: String,
    },
}

pub(crate) struct PreparedReload {
    pub(crate) line_ending: LineEnding,
    pub(crate) saved_fingerprint: ContentFingerprint,
    pub(crate) disk_metadata: Option<DiskMetadata>,
    pub(crate) body: PreparedReloadBody,
}

pub(crate) fn sanitize_effective_text_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(
            crate::settings::EFFECTIVE_TEXT_SCALE_MIN,
            crate::settings::EFFECTIVE_TEXT_SCALE_MAX,
        )
    } else {
        1.0
    }
}

fn mono_line_px_for_scale(scale: f32) -> f32 {
    crate::ui::kit_with_scale(false, scale).ty.mono.line_px()
}

impl PreparedReload {
    pub(crate) fn from_contents(
        contents: String,
        mode: DocumentMode,
        start_block_id: u64,
        text_scale: f32,
    ) -> Self {
        let line_ending = LineEnding::detect(&contents);
        let saved_fingerprint = ContentFingerprint::of_str(&contents);
        let text_scale = sanitize_effective_text_scale(text_scale);
        let body = match mode {
            DocumentMode::Source => PreparedReloadBody::Source {
                edit: Box::new(TextEdit::new(contents)),
            },
            DocumentMode::Preview => {
                let mut next_block_id = start_block_id;
                let blocks = BlockStore::from_markdown(contents, &mut next_block_id);
                let metadata = compute_block_metadata(&blocks, text_scale);
                PreparedReloadBody::Preview {
                    blocks: Box::new(blocks),
                    next_block_id,
                    metadata: Box::new(metadata),
                    text_scale,
                }
            }
            DocumentMode::Split => {
                let mut next_block_id = start_block_id;
                let blocks = BlockStore::from_markdown(contents.clone(), &mut next_block_id);
                let metadata = compute_block_metadata(&blocks, text_scale);
                PreparedReloadBody::Split {
                    edit: Box::new(TextEdit::new(contents)),
                    blocks: Box::new(blocks),
                    next_block_id,
                    metadata: Box::new(metadata),
                    text_scale,
                }
            }
        };
        Self {
            line_ending,
            saved_fingerprint,
            disk_metadata: None,
            body,
        }
    }

    pub(crate) fn with_disk_metadata(mut self, disk_metadata: Option<DiskMetadata>) -> Self {
        self.disk_metadata = disk_metadata;
        self
    }
}

/// Per-axis `[start, len]` bounds for a table's rows or columns.
///
/// Tracks validity and strict monotonicity (`end[i] <= start[i + 1]` and
/// `end[i] < end[i + 1]`) incrementally in `O(1)` per write so hit-testing can
/// use zero-allocation `O(log N)` binary search whenever geometry is dense and
/// ordered, while automatically falling back to a linear scan for sparse or
/// unsorted synthetic geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AxisBounds {
    entries: Vec<Option<[f32; 2]>>,
    invalid_count: usize,
    order_violations: usize,
}

impl AxisBounds {
    #[inline]
    fn is_valid_bound(entry: Option<[f32; 2]>) -> bool {
        matches!(
            entry,
            Some([start, len])
                if start.is_finite()
                    && len.is_finite()
                    && len >= 0.0
                    && (start + len).is_finite()
        )
    }

    #[inline]
    fn is_ordered_pair(a: Option<[f32; 2]>, b: Option<[f32; 2]>) -> bool {
        match (a, b) {
            (Some([s0, l0]), Some([s1, l1])) => {
                let e0 = s0 + l0;
                let e1 = s1 + l1;
                s0.is_finite()
                    && l0.is_finite()
                    && l0 >= 0.0
                    && e0.is_finite()
                    && s1.is_finite()
                    && l1.is_finite()
                    && l1 >= 0.0
                    && e1.is_finite()
                    && e0 <= s1
                    && e0 < e1
            }
            _ => false,
        }
    }

    #[inline]
    pub(crate) fn is_binary_searchable(&self) -> bool {
        self.invalid_count == 0 && self.order_violations == 0
    }

    #[inline]
    pub(crate) fn get(&self, idx: usize) -> Option<[f32; 2]> {
        self.entries.get(idx).copied().flatten()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn set(&mut self, idx: usize, bounds: [f32; 2]) {
        if let Some(Some(existing)) = self.entries.get(idx)
            && existing[0].to_bits() == bounds[0].to_bits()
            && existing[1].to_bits() == bounds[1].to_bits()
        {
            return;
        }
        if idx >= self.entries.len() {
            while self.entries.len() < idx {
                if !self.entries.is_empty() {
                    self.order_violations += 1;
                }
                self.invalid_count += 1;
                self.entries.push(None);
            }
            let entry = Some(bounds);
            if !Self::is_valid_bound(entry) {
                self.invalid_count += 1;
            }
            if let Some(&prev) = self.entries.last()
                && !Self::is_ordered_pair(prev, entry)
            {
                self.order_violations += 1;
            }
            self.entries.push(entry);
            return;
        }

        let old = self.entries[idx];
        if !Self::is_valid_bound(old) {
            self.invalid_count -= 1;
        }
        if idx > 0 && !Self::is_ordered_pair(self.entries[idx - 1], old) {
            self.order_violations -= 1;
        }
        if idx + 1 < self.entries.len() && !Self::is_ordered_pair(old, self.entries[idx + 1]) {
            self.order_violations -= 1;
        }

        let new_entry = Some(bounds);
        self.entries[idx] = new_entry;
        if !Self::is_valid_bound(new_entry) {
            self.invalid_count += 1;
        }
        if idx > 0 && !Self::is_ordered_pair(self.entries[idx - 1], new_entry) {
            self.order_violations += 1;
        }
        if idx + 1 < self.entries.len() && !Self::is_ordered_pair(new_entry, self.entries[idx + 1])
        {
            self.order_violations += 1;
        }
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        while self.entries.len() > len {
            let removed = self.entries.pop().unwrap();
            if !Self::is_valid_bound(removed) {
                self.invalid_count -= 1;
            }
            if let Some(&prev) = self.entries.last()
                && !Self::is_ordered_pair(prev, removed)
            {
                self.order_violations -= 1;
            }
        }
    }

    pub(crate) fn hit_test(&self, q: f32) -> Option<(usize, [f32; 2])> {
        if self.entries.is_empty() {
            return None;
        }
        if self.is_binary_searchable() && q.is_finite() {
            let idx = self.entries.partition_point(|entry| {
                let [start, len] = entry.unwrap();
                start + len < q
            });
            if idx == self.entries.len() {
                let last = self.entries.len() - 1;
                return Some((last, self.entries[last].unwrap()));
            }
            let cur = self.entries[idx].unwrap();
            if cur[0] <= q {
                return Some((idx, cur));
            }
            if idx == 0 {
                return Some((0, cur));
            }
            let prev = self.entries[idx - 1].unwrap();
            let d_prev = q - (prev[0] + prev[1]);
            let d_cur = cur[0] - q;
            return if d_prev <= d_cur {
                Some((idx - 1, prev))
            } else {
                Some((idx, cur))
            };
        }

        // Fallback linear scan for sparse, unsorted, or non-finite bounds.
        for (idx, entry) in self.entries.iter().enumerate() {
            if let Some([start, len]) = *entry
                && q >= start
                && q <= start + len
            {
                return Some((idx, [start, len]));
            }
        }
        let mut best: Option<(f32, usize, [f32; 2])> = None;
        for (idx, entry) in self.entries.iter().enumerate() {
            if let Some([start, len]) = *entry {
                let dist = (start - q).max(q - (start + len)).max(0.0);
                if best.is_none_or(|(bd, ..)| dist < bd) {
                    best = Some((dist, idx, [start, len]));
                }
            }
        }
        best.map(|(_, idx, bounds)| (idx, bounds))
    }
}

/// Per-table cached row vertical bounds (`[y_doc, height]`) and column
/// horizontal bounds (`[x, width]`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TableLayoutRects {
    pub(crate) rows: AxisBounds,
    pub(crate) cols: AxisBounds,
}

impl TableLayoutRects {
    #[cfg(test)]
    #[inline]
    pub(crate) fn record_cell(&mut self, r: usize, c: usize, rect: [f32; 4]) {
        self.rows.set(r, [rect[1], rect[3]]);
        self.cols.set(c, [rect[0], rect[2]]);
    }

    #[inline]
    pub(crate) fn record_row(&mut self, r: usize, bounds: [f32; 2]) {
        self.rows.set(r, bounds);
    }

    #[inline]
    pub(crate) fn record_col(&mut self, c: usize, bounds: [f32; 2]) {
        self.cols.set(c, bounds);
    }

    #[inline]
    pub(crate) fn sync_dims(&mut self, row_count: usize, col_count: usize) {
        self.rows.truncate(row_count);
        self.cols.truncate(col_count);
    }

    #[inline]
    pub(crate) fn sync_cols(&mut self, col_count: usize) {
        self.cols.truncate(col_count);
    }

    #[inline]
    pub(crate) fn cell_doc_rect(&self, r: usize, c: usize) -> Option<[f32; 4]> {
        let [y_doc, h] = self.rows.get(r)?;
        let [x, w] = self.cols.get(c)?;
        Some([x, y_doc, w, h])
    }

    #[inline]
    pub(crate) fn hit_test(&self, wx: f32, y_doc: f32) -> Option<(usize, usize, [f32; 4])> {
        let (r, [ry_doc, rh]) = self.rows.hit_test(y_doc)?;
        let (c, [cx, cw]) = self.cols.hit_test(wx)?;
        Some((r, c, [cx, ry_doc, cw, rh]))
    }
}

pub(crate) struct OpenDocument {
    pub(crate) edit: TextEdit,
    pub(crate) saved_fingerprint: ContentFingerprint,
    pub(crate) disk_metadata: Option<DiskMetadata>,
    pub(crate) notice: Option<DocumentNotice>,
    pub(crate) dismissed_external_fingerprint: Option<ContentFingerprint>,
    pub(crate) line_ending: LineEnding,
    pub(crate) origin: DocumentOrigin,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) mode: DocumentMode,
    pub(crate) expanded_code: Vec<u64>,
    pub(crate) copied_block: Option<u64>,
    pub(crate) blocks: BlockStore,
    pub(crate) next_block_id: u64,
    pub(crate) focused_block: Option<u64>,
    pub(crate) focused_gutter_block: Option<u64>,
    pub(crate) focused_table_toolbar: Option<u64>,
    pub(crate) active_code_block: Option<u64>,
    pub(crate) active_frontmatter_block: Option<u64>,
    pub(crate) active_math_block: Option<u64>,
    pub(crate) collapsed_frontmatter: Vec<u64>,
    pub(crate) folded_blocks: HashSet<u64>,
    pub(crate) cached_visible_blocks: Vec<usize>,
    pub(crate) cached_visible_folded_counts: Vec<usize>,
    pub(crate) cached_block_to_visible: Vec<Option<usize>>,
    pub(crate) slash_dismissed_block: Option<u64>,
    pub(crate) slash_selected: usize,
    pub(crate) wikilink_dismissed: Option<(Option<u64>, usize)>,
    pub(crate) wikilink_selected: usize,
    pub(crate) link_popover: Option<LinkPopoverState>,
    pub(crate) format_block_picker: bool,
    pub(crate) alert_picker: Option<u64>,
    pub(crate) code_lang_picker: Option<CodeLangPickerState>,
    pub(crate) image_editor: Option<ImageBlockEditorState>,
    pub(crate) staged_assets_dirs: Vec<std::sync::Arc<tempfile::TempDir>>,
    pub(crate) fallback_edit: TextEdit,
    pub(crate) block_rects: HashMap<u64, [f32; 4]>,
    pub(crate) rich_field_doc_rects: HashMap<u64, [f32; 4]>,
    pub(crate) table_cell_doc_rects: HashMap<u64, TableLayoutRects>,
    pub(crate) table_body_windows: HashMap<u64, (usize, usize)>,
    pub(crate) canvas_y: f32,
    pub(crate) last_prune_canvas_y: Option<f32>,
    pub(crate) block_doc_y: HashMap<u64, f32>,
    pub(crate) active_heading: Option<String>,
    pub(crate) block_drag: Option<BlockDragState>,
    pub(crate) selection: Option<selection::PreviewSelection>,
    pub(crate) selection_drag: Option<selection::SelectionDrag>,
    pub(crate) block_menu: Option<usize>,
    pub(crate) structure_rev: u64,
    pub(crate) headings_rev: u64,
    pub(crate) block_revs: HashMap<u64, u64>,
    pub(crate) mermaid_preview_debounce: HashMap<u64, MermaidPreviewDebounce>,
    pub(crate) math_preview_debounce: HashMap<u64, MathPreviewDebounce>,
    pub(crate) cached_headings: Vec<Heading>,
    pub(crate) cached_heading_keys: HashSet<String>,
    pub(crate) cached_row_keys: Vec<String>,
    pub(crate) cached_ordered_nums: Vec<Option<usize>>,
    pub(crate) cached_code_indices: Vec<Option<usize>>,
    pub(crate) cached_image_blocks: Vec<CachedImageBlock>,
    cached_image_key_index: Option<CachedImageKeyIndex>,
    pub(crate) cached_row_heights: Vec<f32>,
    pub(crate) cached_row_offsets: Vec<f32>,
    pub(crate) cached_block_text_stats: Vec<DocumentTextStats>,
    pub(crate) cached_text_stats: Cell<DocumentTextStats>,
    pub(crate) cached_source_stats_dirty: Cell<bool>,
    pub(crate) cached_source_headings_dirty: bool,
    pub(crate) source_metadata_debounce_at: Option<f64>,
    pub(crate) split_preview_dirty: bool,
    pub(crate) split_preview_debounce_at: Option<f64>,
    pub(crate) split_preview_in_flight: Option<(u64, u64)>,
    pub(crate) split_preview_gen: u64,
    pub(crate) source_scroll_y: f32,
    pub(crate) source_scroll_origin_y: Option<f32>,
    pub(crate) split_scroll_lock: Option<SplitScrollLock>,
    pub(crate) ui_pane_scope: Option<(crate::app::ActivePane, u64)>,
    pub(crate) cached_text_scale: f32,
    pub(crate) cached_mono_line_px: f32,
    cached_source_line_starts: RefCell<Option<Vec<usize>>>,
    pub(crate) cached_prose_width: crate::settings::ProseWidth,
    pub(crate) cached_line_height: f32,
    pub(crate) typewriter_last_target: Option<(u64, u64, u64)>,
    pub(crate) typewriter_last_source_line: Option<usize>,
    pub(crate) cached_dirty: bool,
    pub(crate) cached_source_snapshot: Option<(u64, Arc<str>)>,
    pub(crate) cached_preview_snapshot: Option<(u64, LineEnding, Arc<FingerprintSnapshot>)>,
    pub(crate) edit_rev: u64,
    pub(crate) saved_rev: Option<u64>,
    pub(crate) dirty_reconcile_pending: bool,
    pub(crate) dirty_reconcile_at: Option<f64>,
    pub(crate) dirty_reconcile_in_flight: Option<(u64, u64)>,
    pub(crate) dirty_reconcile_gen: u64,
    pub(crate) reload_gen: u64,
    pub(crate) recovery_id: String,
    pub(crate) auto_save_at: Option<f64>,
    pub(crate) auto_save_in_flight_rev: Option<u64>,
    pub(crate) auto_save_conflict_rev: Option<u64>,
    pub(crate) recovery_snapshot_at: Option<f64>,
    pub(crate) recovery_written_rev: Option<u64>,
    pub(crate) history: history::DocumentHistory,
    pub(crate) pending_edit_snapshot: Option<PendingEditSnapshot>,
    pub(crate) pending_source_snapshot: Option<SourceSnapshot>,
    pub(crate) source_unfocused_top_rev: Option<u64>,
    pub(crate) find_replace: FindReplaceState,
    pub(crate) spellcheck: crate::spellcheck::SpellcheckDocumentState,
    #[cfg(test)]
    full_find_scan_count: usize,
    #[cfg(test)]
    incremental_source_find_scan_count: usize,
    #[cfg(test)]
    pub(crate) source_heading_parse_count: usize,
    #[cfg(test)]
    pub(crate) source_stats_scan_count: Cell<usize>,
    #[cfg(test)]
    pub(crate) full_block_metadata_compute_count: usize,
    #[cfg(test)]
    pub(crate) image_source_resolve_count: usize,
    #[cfg(test)]
    pub(crate) image_height_block_inspect_count: usize,
    #[cfg(test)]
    pub(crate) source_line_starts_build_count: Cell<usize>,
}

impl OpenDocument {
    pub(crate) fn new(contents: String, origin: DocumentOrigin) -> Self {
        Self::new_with_text_scale(contents, origin, 1.0)
    }

    pub(crate) fn new_with_text_scale(
        contents: String,
        origin: DocumentOrigin,
        text_scale: f32,
    ) -> Self {
        let cached_text_scale = sanitize_effective_text_scale(text_scale);
        let mode = match origin {
            DocumentOrigin::Untitled => DocumentMode::Source,
            DocumentOrigin::File(_) => DocumentMode::Preview,
        };
        let line_ending = LineEnding::detect(&contents);
        let saved_fingerprint = ContentFingerprint::of_str(&contents);
        let mut next_block_id = 1u64;
        let (edit, blocks) = match mode {
            DocumentMode::Source => {
                let mut e = TextEdit::new(contents);
                if matches!(origin, DocumentOrigin::Untitled) {
                    e.focused = true;
                }
                (e, BlockStore::empty())
            }
            DocumentMode::Preview => (
                TextEdit::new(""),
                BlockStore::from_markdown(contents, &mut next_block_id),
            ),
            DocumentMode::Split => (
                TextEdit::new(contents.clone()),
                BlockStore::from_markdown(contents, &mut next_block_id),
            ),
        };
        let mut doc = Self {
            edit,
            saved_fingerprint,
            disk_metadata: None,
            notice: None,
            dismissed_external_fingerprint: None,
            line_ending,
            origin,
            canonical_path: None,
            mode,
            expanded_code: Vec::new(),
            copied_block: None,
            blocks,
            next_block_id,
            focused_block: None,
            focused_gutter_block: None,
            focused_table_toolbar: None,
            active_code_block: None,
            active_frontmatter_block: None,
            active_math_block: None,
            collapsed_frontmatter: Vec::new(),
            folded_blocks: HashSet::new(),
            cached_visible_blocks: Vec::new(),
            cached_visible_folded_counts: Vec::new(),
            cached_block_to_visible: Vec::new(),
            slash_dismissed_block: None,
            slash_selected: 0,
            wikilink_dismissed: None,
            wikilink_selected: 0,
            link_popover: None,
            format_block_picker: false,
            alert_picker: None,
            code_lang_picker: None,
            image_editor: None,
            staged_assets_dirs: Vec::new(),
            fallback_edit: TextEdit::new(""),
            block_rects: HashMap::new(),
            rich_field_doc_rects: HashMap::new(),
            table_cell_doc_rects: HashMap::new(),
            table_body_windows: HashMap::new(),
            canvas_y: TITLEBAR_HEIGHT + 1.0,
            last_prune_canvas_y: None,
            block_doc_y: HashMap::new(),
            active_heading: None,
            block_drag: None,
            selection: None,
            selection_drag: None,
            block_menu: None,
            structure_rev: 1,
            headings_rev: 1,
            block_revs: HashMap::new(),
            mermaid_preview_debounce: HashMap::new(),
            math_preview_debounce: HashMap::new(),
            cached_headings: Vec::new(),
            cached_heading_keys: HashSet::new(),
            cached_row_keys: Vec::new(),
            cached_ordered_nums: Vec::new(),
            cached_code_indices: Vec::new(),
            cached_image_blocks: Vec::new(),
            cached_image_key_index: None,
            cached_row_heights: Vec::new(),
            cached_row_offsets: Vec::new(),
            cached_block_text_stats: Vec::new(),
            cached_text_stats: Cell::new(DocumentTextStats::default()),
            cached_source_stats_dirty: Cell::new(false),
            cached_source_headings_dirty: false,
            source_metadata_debounce_at: None,
            split_preview_dirty: false,
            split_preview_debounce_at: None,
            split_preview_in_flight: None,
            split_preview_gen: 0,
            source_scroll_y: 0.0,
            source_scroll_origin_y: None,
            split_scroll_lock: None,
            ui_pane_scope: None,
            cached_text_scale,
            cached_mono_line_px: mono_line_px_for_scale(cached_text_scale),
            cached_source_line_starts: RefCell::new(None),
            cached_prose_width: crate::settings::ProseWidth::Standard,
            cached_line_height: crate::settings::LINE_HEIGHT_DEFAULT,
            typewriter_last_target: None,
            typewriter_last_source_line: None,
            cached_dirty: false,
            cached_source_snapshot: None,
            cached_preview_snapshot: None,
            edit_rev: 0,
            saved_rev: Some(0),
            dirty_reconcile_pending: false,
            dirty_reconcile_at: None,
            dirty_reconcile_in_flight: None,
            dirty_reconcile_gen: 0,
            reload_gen: 0,
            recovery_id: crate::session::alloc_recovery_id(),
            auto_save_at: None,
            auto_save_in_flight_rev: None,
            auto_save_conflict_rev: None,
            recovery_snapshot_at: None,
            recovery_written_rev: None,
            history: history::DocumentHistory::default(),
            pending_edit_snapshot: None,
            pending_source_snapshot: None,
            source_unfocused_top_rev: None,
            find_replace: FindReplaceState::default(),
            spellcheck: crate::spellcheck::SpellcheckDocumentState::default(),
            #[cfg(test)]
            full_find_scan_count: 0,
            #[cfg(test)]
            incremental_source_find_scan_count: 0,
            #[cfg(test)]
            source_heading_parse_count: 0,
            #[cfg(test)]
            source_stats_scan_count: Cell::new(0),
            #[cfg(test)]
            full_block_metadata_compute_count: 0,
            #[cfg(test)]
            image_source_resolve_count: 0,
            #[cfg(test)]
            image_height_block_inspect_count: 0,
            #[cfg(test)]
            source_line_starts_build_count: Cell::new(0),
        };
        match doc.mode {
            DocumentMode::Preview => doc.refresh_block_metadata(),
            DocumentMode::Split => {
                doc.refresh_block_metadata();
                doc.refresh_split_heading_offsets();
            }
            DocumentMode::Source => {
                doc.refresh_source_headings();
                if doc.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES {
                    doc.cached_text_stats.set(count_text_stats(&doc.edit.text));
                } else {
                    doc.cached_source_stats_dirty.set(true);
                }
            }
        }
        doc
    }

    fn recompute_source_text_stats(&self) {
        #[cfg(test)]
        self.source_stats_scan_count
            .set(self.source_stats_scan_count.get() + 1);
        self.cached_text_stats
            .set(count_text_stats(&self.edit.text));
        self.cached_source_stats_dirty.set(false);
    }

    pub(crate) fn refresh_source_headings(&mut self) {
        #[cfg(test)]
        {
            self.source_heading_parse_count += 1;
        }
        let parsed = headings(&self.edit.text);
        self.cached_source_headings_dirty = false;
        if self.cached_headings != parsed {
            let headings_changed = !headings_identity_equal(&self.cached_headings, &parsed);
            self.cached_heading_keys = parsed.iter().map(|h| h.key.clone()).collect();
            self.cached_headings = parsed;
            self.structure_rev = self.structure_rev.wrapping_add(1);
            if headings_changed {
                self.headings_rev = self.headings_rev.wrapping_add(1);
            }
        }
    }

    pub(crate) fn refresh_split_heading_offsets(&mut self) {
        if self.mode != DocumentMode::Split || self.cached_headings.is_empty() {
            return;
        }
        if !self.blocks.is_touched() {
            for heading in &mut self.cached_headings {
                if let Some(offset) = self
                    .blocks
                    .heading_line_start_offset_at(heading.block_index)
                {
                    heading.offset = offset;
                }
            }
            return;
        }
        let parsed = parse_headings(&self.edit.text);
        for (heading, src) in self.cached_headings.iter_mut().zip(parsed.iter()) {
            heading.offset = src.offset;
        }
    }

    fn apply_reconciled_split_preview(&mut self, reconciled: ReconciledBlockStore) {
        self.blocks = reconciled.store;
        for id in reconciled.removed_ids {
            self.block_revs.remove(&id);
            self.mermaid_preview_debounce.remove(&id);
            self.math_preview_debounce.remove(&id);
        }
        for id in reconciled.ref_map_affected_ids {
            self.bump_block_rev(id);
        }
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.refresh_split_heading_offsets();
        self.split_preview_dirty = false;
        self.split_preview_debounce_at = None;
        self.split_preview_in_flight = None;
        self.cached_preview_snapshot = None;
    }

    pub(crate) fn sync_split_preview_now(&mut self) {
        if self.mode != DocumentMode::Split {
            self.split_preview_dirty = false;
            self.split_preview_debounce_at = None;
            self.split_preview_in_flight = None;
            return;
        }
        let reconciled = BlockStore::from_markdown_reconciled(
            self.edit.text.clone(),
            &self.blocks,
            &mut self.next_block_id,
        );
        self.apply_reconciled_split_preview(reconciled);
    }

    pub(crate) fn schedule_split_preview_sync(&mut self, tx: Option<&mut Tx>) {
        if self.mode != DocumentMode::Split {
            self.split_preview_dirty = false;
            self.split_preview_debounce_at = None;
            self.split_preview_in_flight = None;
            return;
        }
        if self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES {
            self.sync_split_preview_now();
            return;
        }
        self.split_preview_dirty = true;
        self.split_preview_in_flight = None;
        if let Some(tx) = tx {
            let due = tx.clock() + SPLIT_PREVIEW_DEBOUNCE_SECS;
            self.split_preview_debounce_at = Some(due);
            tx.wake_at(due);
        }
    }

    pub(crate) fn prepare_async_split_preview(&mut self) -> (u64, u64, String) {
        self.split_preview_gen = self.split_preview_gen.wrapping_add(1);
        let edit_rev = self.edit_rev;
        let generation = self.split_preview_gen;
        self.split_preview_debounce_at = None;
        self.split_preview_in_flight = Some((edit_rev, generation));
        (edit_rev, generation, self.edit.text.clone())
    }

    pub(crate) fn take_due_split_preview_job(
        &mut self,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> Option<(u64, u64, String)> {
        if self.mode != DocumentMode::Split {
            self.split_preview_dirty = false;
            self.split_preview_debounce_at = None;
            self.split_preview_in_flight = None;
            return None;
        }
        if !self.split_preview_dirty {
            self.split_preview_debounce_at = None;
            return None;
        }
        if self
            .split_preview_in_flight
            .is_some_and(|(rev, _)| rev == self.edit_rev)
        {
            return None;
        }
        match self.split_preview_debounce_at {
            None => {
                let due = now + SPLIT_PREVIEW_DEBOUNCE_SECS;
                self.split_preview_debounce_at = Some(due);
                if let Some(tx) = tx {
                    tx.wake_at(due);
                }
                None
            }
            Some(due) if now >= due => Some(self.prepare_async_split_preview()),
            Some(_) => None,
        }
    }

    pub(crate) fn apply_split_preview_result(
        &mut self,
        edit_rev: u64,
        generation: u64,
        parsed: ParsedRawBlockSlots,
    ) -> bool {
        if self.mode != DocumentMode::Split
            || self.edit_rev != edit_rev
            || self.split_preview_in_flight != Some((edit_rev, generation))
        {
            return false;
        }
        let reconciled =
            BlockStore::from_parsed_reconciled(parsed, &self.blocks, &mut self.next_block_id);
        self.apply_reconciled_split_preview(reconciled);
        true
    }

    fn set_cached_text_scale(&mut self, scale: f32) {
        self.cached_text_scale = scale;
        self.cached_mono_line_px = mono_line_px_for_scale(scale);
    }

    pub(crate) fn invalidate_source_line_starts(&self) {
        *self.cached_source_line_starts.borrow_mut() = None;
    }

    fn with_source_line_starts<R>(&self, f: impl FnOnce(&[usize]) -> R) -> R {
        let mut cache = self.cached_source_line_starts.borrow_mut();
        let starts = cache.get_or_insert_with(|| {
            #[cfg(test)]
            self.source_line_starts_build_count
                .set(self.source_line_starts_build_count.get() + 1);
            let mut starts = vec![0usize];
            for (idx, b) in self.edit.text.bytes().enumerate() {
                if b == b'\n' {
                    starts.push(idx + 1);
                }
            }
            starts
        });
        f(starts)
    }

    pub(crate) fn source_offset_for_scroll_y(&self, scroll_y: f32) -> usize {
        if self.edit.text.is_empty() || scroll_y <= 0.0 {
            return 0;
        }
        let line_px = self.cached_mono_line_px.max(1.0);
        let target_line = ((scroll_y + 24.0) / line_px).floor().max(0.0) as usize;
        if target_line == 0 {
            return 0;
        }
        self.with_source_line_starts(|starts| {
            starts
                .get(target_line)
                .copied()
                .unwrap_or(self.edit.text.len())
        })
    }

    pub(crate) fn preview_scroll_y_for_block(&self, block_idx: usize) -> f32 {
        let vis_idx = self.visible_index_or_ancestor(block_idx);
        let clamped = vis_idx.min(self.cached_row_offsets.len().saturating_sub(1));
        self.cached_row_offsets
            .get(clamped)
            .copied()
            .unwrap_or(0.0)
            .max(0.0)
    }

    pub(crate) fn lock_split_scroll(&mut self, origin: ScrollOrigin, now: f64) {
        self.split_scroll_lock = Some(SplitScrollLock {
            origin,
            expires_at: now + SPLIT_SCROLL_LOCK_SECS,
        });
    }

    pub(crate) fn is_split_scroll_locked_by(&self, other: ScrollOrigin, now: f64) -> bool {
        self.split_scroll_lock
            .is_some_and(|lock| lock.origin == other && now < lock.expires_at)
    }

    pub(crate) fn sync_preview_scroll_from_source(
        &mut self,
        scroll_y: f32,
        now: f64,
        tx: &mut Tx,
    ) -> bool {
        if self.mode != DocumentMode::Split || self.blocks.is_empty() {
            return false;
        }
        if (self.source_scroll_y - scroll_y).abs() <= 1.0 {
            return false;
        }
        self.source_scroll_y = scroll_y;
        if self.is_split_scroll_locked_by(ScrollOrigin::Preview, now) {
            return false;
        }
        let offset = self.source_offset_for_scroll_y(scroll_y);
        let block_idx = self
            .blocks
            .map_source_offset_to_block(offset)
            .map_or(0, |(idx, _, _)| idx);
        let target_y = self.preview_scroll_y_for_block(block_idx);
        self.lock_split_scroll(ScrollOrigin::Source, now);
        tx.scroll_to_y("document-scroll", target_y);
        true
    }

    pub(crate) fn sync_source_scroll_from_preview(&mut self, now: f64, tx: &mut Tx) -> bool {
        if self.mode != DocumentMode::Split || self.blocks.is_empty() {
            return false;
        }
        if self.is_split_scroll_locked_by(ScrollOrigin::Source, now) {
            return false;
        }
        let block_idx = self.preview_top_visible_block_index().unwrap_or(0);
        let offset = self.blocks.source_offset_for_block(block_idx).unwrap_or(0);
        let target_y = self.source_scroll_y_for_offset(offset);
        self.source_scroll_y = target_y;
        self.lock_split_scroll(ScrollOrigin::Preview, now);
        tx.scroll_to_y("source-scroll", target_y);
        true
    }

    pub(crate) fn refresh_source_headings_if_dirty(&mut self) -> bool {
        if self.mode == DocumentMode::Split {
            if self.split_preview_dirty {
                self.sync_split_preview_now();
                return true;
            }
            return false;
        }
        if self.mode != DocumentMode::Source || !self.cached_source_headings_dirty {
            return false;
        }
        self.refresh_source_headings();
        true
    }

    pub(crate) fn source_scroll_y_for_offset(&self, offset: usize) -> f32 {
        let clamped = self.edit.text.floor_char_boundary(offset);
        let line_idx =
            self.with_source_line_starts(|starts| starts.partition_point(|&s| s <= clamped) - 1);
        let line_px = self.cached_mono_line_px;
        (line_idx as f32 * line_px - 24.0).max(0.0)
    }

    pub(crate) fn active_block_id(&self) -> Option<u64> {
        self.focused_block
            .or(self.active_code_block)
            .or(self.active_math_block)
            .or(self.active_frontmatter_block)
            .or_else(|| self.image_editor.as_ref().map(|e| e.block_id))
    }

    pub(crate) fn source_caret_line(&self) -> usize {
        let clamped = self.edit.text.floor_char_boundary(self.edit.focus);
        self.with_source_line_starts(|starts| starts.partition_point(|&s| s <= clamped) - 1)
    }

    pub(crate) fn source_typewriter_scroll_y(&self) -> f32 {
        let line_idx = self.source_caret_line();
        let line_px = self.cached_mono_line_px;
        (line_idx as f32 * line_px + line_px * 0.5).max(0.0)
    }

    pub(crate) fn scroll_source_to_offset(&self, offset: usize, tx: &mut Tx) {
        let target_y = self.source_scroll_y_for_offset(offset);
        tx.scroll_to_y("source-scroll", target_y);
    }

    pub(crate) fn jump_to_source_offset(&mut self, offset: usize, tx: &mut Tx) {
        let clamped = self.edit.text.floor_char_boundary(offset);
        self.edit.set_caret(clamped);
        self.edit.focused = true;
        self.scroll_source_to_offset(clamped, tx);
        tx.focus("source-editor", false);
    }

    fn preview_top_visible_block_index(&self) -> Option<usize> {
        let vis_len = self.visible_row_count();
        if vis_len == 0 || self.cached_row_offsets.is_empty() {
            return None;
        }
        let viewport_top_doc_y = scaled_titlebar_height(self.cached_text_scale) - self.canvas_y;
        if viewport_top_doc_y <= 48.0 {
            return None;
        }
        let split = self
            .cached_row_offsets
            .partition_point(|&off| 48.0 + off <= viewport_top_doc_y);
        let vis_idx = split.saturating_sub(1).min(vis_len - 1);
        let block_idx = self.visible_block_at(vis_idx)?;
        (block_idx > 0).then_some(block_idx)
    }

    pub(crate) fn preview_spellcheck_vis_range(&self, viewport_h: f32) -> Range<usize> {
        const FALLBACK_WINDOW_ROWS: usize = 64;
        let vis_len = self.visible_row_count();
        if vis_len == 0 {
            return 0..0;
        }
        if self.cached_row_offsets.len() < 2 || !self.canvas_y.is_finite() {
            return 0..vis_len.min(FALLBACK_WINDOW_ROWS);
        }
        let vp_h = if viewport_h.is_finite() && viewport_h > 0.0 {
            viewport_h
        } else {
            crate::app::DEFAULT_WINDOW_SIZE.1
        };
        let overscan = (vp_h * 0.5).clamp(240.0, 600.0);
        let viewport_top_doc_y = scaled_titlebar_height(self.cached_text_scale) - self.canvas_y;
        let min_doc_y = (viewport_top_doc_y - overscan).max(0.0);
        let max_doc_y = viewport_top_doc_y + vp_h + overscan;
        let start_split = self
            .cached_row_offsets
            .partition_point(|&off| 48.0 + off <= min_doc_y);
        let start_vis = start_split.saturating_sub(1).min(vis_len);
        let end_split = self
            .cached_row_offsets
            .partition_point(|&off| 48.0 + off < max_doc_y);
        let end_vis = end_split.min(vis_len).max(start_vis);
        start_vis..end_vis
    }

    pub(crate) fn for_each_preview_spellcheck_block(
        &self,
        vis_range: Range<usize>,
        mut f: impl FnMut(usize, u64),
    ) {
        let focused_id = self.focused_block;
        let mut saw_focused = false;
        for vis_idx in vis_range {
            let Some(block_idx) = self.visible_block_at(vis_idx) else {
                continue;
            };
            let Some(block_id) = self.blocks.id_at(block_idx) else {
                continue;
            };
            if Some(block_id) == focused_id {
                saw_focused = true;
            }
            f(block_idx, block_id);
        }
        if !saw_focused
            && let Some(fid) = focused_id
            && let Some(block_idx) = self.blocks.position_by_id(fid)
        {
            f(block_idx, fid);
        }
    }

    pub(crate) fn has_dirty_preview_spellcheck_blocks(
        &self,
        vis_range: Range<usize>,
        settings_epoch: u64,
    ) -> bool {
        let epoch_matches = self.spellcheck.checked_blocks_epoch == Some(settings_epoch);
        let mut dirty = false;
        self.for_each_preview_spellcheck_block(vis_range, |block_idx, block_id| {
            if dirty || !self.blocks.is_rich_at(block_idx) {
                return;
            }
            let block_rev = self.block_revs.get(&block_id).copied().unwrap_or(0);
            if (!epoch_matches
                || self.spellcheck.checked_block_revs.get(&block_id).copied() != Some(block_rev))
                && self.spellcheck.in_flight_block_revs.get(&block_id).copied() != Some(block_rev)
            {
                dirty = true;
            }
        });
        dirty
    }

    pub(crate) fn text_stats(&self) -> DocumentTextStats {
        if self.mode.uses_source_buffer()
            && self.cached_source_stats_dirty.get()
            && self.source_metadata_debounce_at.is_none()
        {
            self.recompute_source_text_stats();
        }
        self.cached_text_stats.get()
    }

    pub(crate) fn schedule_source_metadata_debounce(&mut self, tx: &mut Tx) {
        if !self.mode.uses_source_buffer()
            || self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES
            || (!self.cached_source_stats_dirty.get() && !self.cached_source_headings_dirty)
        {
            self.source_metadata_debounce_at = None;
            return;
        }
        let due = tx.clock() + SOURCE_METADATA_DEBOUNCE_SECS;
        self.source_metadata_debounce_at = Some(due);
        tx.wake_at(due);
    }

    pub(crate) fn poll_source_metadata_debounce(
        &mut self,
        now: f64,
        outline_visible: bool,
    ) -> bool {
        if !self.mode.uses_source_buffer() {
            self.source_metadata_debounce_at = None;
            return false;
        }
        let Some(due) = self.source_metadata_debounce_at else {
            return false;
        };
        if now < due {
            return false;
        }
        self.source_metadata_debounce_at = None;
        let mut changed = false;
        if self.cached_source_stats_dirty.get() {
            self.recompute_source_text_stats();
            changed = true;
        }
        if outline_visible && self.cached_source_headings_dirty {
            if self.mode == DocumentMode::Split {
                self.refresh_split_heading_offsets();
                self.cached_source_headings_dirty = false;
            } else {
                self.refresh_source_headings();
            }
            changed = true;
        }
        changed
    }

    pub(crate) fn flush_source_metadata(&mut self, include_headings: bool) -> bool {
        self.source_metadata_debounce_at = None;
        if !self.mode.uses_source_buffer() {
            self.cached_source_headings_dirty = false;
            return false;
        }
        let mut changed = false;
        if self.cached_source_stats_dirty.get() {
            self.recompute_source_text_stats();
            changed = true;
        }
        if include_headings && self.cached_source_headings_dirty {
            if self.mode == DocumentMode::Split {
                self.refresh_split_heading_offsets();
                self.cached_source_headings_dirty = false;
            } else {
                self.refresh_source_headings();
            }
            changed = true;
        }
        changed
    }

    pub(crate) fn alloc_block_id(&mut self) -> u64 {
        let id = self.next_block_id;
        self.next_block_id += 1;
        id
    }

    pub(crate) fn bump_block_rev(&mut self, block_id: u64) {
        let rev = self.block_revs.entry(block_id).or_insert(0);
        *rev = rev.wrapping_add(1);
    }

    pub(crate) fn mermaid_preview_rev(&self, block_id: u64) -> u64 {
        if let Some(pending) = self.mermaid_preview_debounce.get(&block_id) {
            pending.committed_rev
        } else {
            self.block_revs.get(&block_id).copied().unwrap_or(0)
        }
    }

    pub(crate) fn schedule_mermaid_preview_debounce(
        &mut self,
        block_id: u64,
        committed_rev: u64,
        tx: &mut Tx,
    ) {
        let due = tx.clock() + MERMAID_PREVIEW_DEBOUNCE_SECS;
        self.mermaid_preview_debounce
            .entry(block_id)
            .and_modify(|pending| pending.due = due)
            .or_insert(MermaidPreviewDebounce { committed_rev, due });
        tx.wake_at(due);
    }

    pub(crate) fn flush_mermaid_preview_debounce(&mut self, block_id: Option<u64>) -> bool {
        if let Some(id) = block_id {
            if self.mermaid_preview_debounce.remove(&id).is_some() {
                self.bump_block_rev(id);
                return true;
            }
            return false;
        }
        if self.mermaid_preview_debounce.is_empty() {
            return false;
        }
        let ids: Vec<u64> = self
            .mermaid_preview_debounce
            .drain()
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn poll_mermaid_preview_debounce(&mut self, now: f64) -> bool {
        if self.mermaid_preview_debounce.is_empty() {
            return false;
        }
        let due_ids: Vec<u64> = self
            .mermaid_preview_debounce
            .iter()
            .filter_map(|(&id, pending)| (now >= pending.due).then_some(id))
            .collect();
        if due_ids.is_empty() {
            return false;
        }
        for id in due_ids {
            self.mermaid_preview_debounce.remove(&id);
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn math_preview_rev(&self, block_id: u64) -> u64 {
        if let Some(pending) = self.math_preview_debounce.get(&block_id) {
            pending.committed_rev
        } else {
            self.block_revs.get(&block_id).copied().unwrap_or(0)
        }
    }

    pub(crate) fn schedule_math_preview_debounce(
        &mut self,
        block_id: u64,
        committed_rev: u64,
        tx: &mut Tx,
    ) {
        let due = tx.clock() + MATH_PREVIEW_DEBOUNCE_SECS;
        self.math_preview_debounce
            .entry(block_id)
            .and_modify(|pending| pending.due = due)
            .or_insert(MathPreviewDebounce { committed_rev, due });
        tx.wake_at(due);
    }

    pub(crate) fn flush_math_preview_debounce(&mut self, block_id: Option<u64>) -> bool {
        if let Some(id) = block_id {
            if self.math_preview_debounce.remove(&id).is_some() {
                self.bump_block_rev(id);
                return true;
            }
            return false;
        }
        if self.math_preview_debounce.is_empty() {
            return false;
        }
        let ids: Vec<u64> = self
            .math_preview_debounce
            .drain()
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn poll_math_preview_debounce(&mut self, now: f64) -> bool {
        if self.math_preview_debounce.is_empty() {
            return false;
        }
        let due_ids: Vec<u64> = self
            .math_preview_debounce
            .iter()
            .filter_map(|(&id, pending)| (now >= pending.due).then_some(id))
            .collect();
        if due_ids.is_empty() {
            return false;
        }
        for id in due_ids {
            self.math_preview_debounce.remove(&id);
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn refresh_single_block_metadata(&mut self, block_id: u64) {
        self.blocks.refresh_footnote_index_for_block(block_id);
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        let vis_len = self.visible_row_count();
        if self.cached_row_heights.len() != vis_len
            || self.cached_row_offsets.len() != vis_len + 1
            || self.cached_row_keys.len() != self.blocks.len()
            || self.cached_block_text_stats.len() != self.blocks.len()
        {
            self.refresh_block_metadata();
            return;
        }

        let new_stats = self.blocks.slot_text_stats(idx);
        let old_stats = self.cached_block_text_stats[idx];
        if new_stats != old_stats {
            let mut total = self.cached_text_stats.get();
            total.sub_assign(old_stats);
            total.add_assign(new_stats);
            self.cached_text_stats.set(total);
            self.cached_block_text_stats[idx] = new_stats;
        }

        if let Some(vis_idx) = self.visible_index_for_block(idx) {
            let new_h = self.blocks.estimate_slot_height_with_layout(
                idx,
                false,
                self.cached_text_scale,
                self.cached_prose_width,
                self.cached_line_height,
            );
            let delta = new_h - self.cached_row_heights[vis_idx];
            if delta != 0.0 {
                self.cached_row_heights[vis_idx] = new_h;
                for off in &mut self.cached_row_offsets[vis_idx + 1..] {
                    *off += delta;
                }
            }
        }

        let is_image_now = self.blocks.image_info_at(idx).is_some();
        let existing_img_pos = self
            .cached_image_blocks
            .binary_search_by_key(&idx, |b| b.block_index)
            .ok();
        match (existing_img_pos, is_image_now) {
            (Some(pos), true) => {
                self.cached_image_blocks[pos].block_id = block_id;
                self.cached_image_key_index = None;
            }
            (Some(pos), false) => {
                self.cached_image_blocks.remove(pos);
                self.cached_image_key_index = None;
            }
            (None, true) => {
                let insert_pos = self
                    .cached_image_blocks
                    .partition_point(|b| b.block_index < idx);
                self.cached_image_blocks.insert(
                    insert_pos,
                    CachedImageBlock {
                        block_index: idx,
                        block_id,
                    },
                );
                self.cached_image_key_index = None;
            }
            (None, false) => {}
        }

        let heading_now = self
            .blocks
            .heading_info_at(idx)
            .map(|(_, lvl, txt)| (lvl, txt.to_owned()));
        let existing_h_pos = self
            .cached_headings
            .binary_search_by_key(&idx, |h| h.block_index)
            .ok()
            .filter(|&pos| self.cached_headings[pos].block_id == block_id);

        match (existing_h_pos, heading_now) {
            (Some(h_pos), Some((level, new_text))) => {
                let old_level = self.cached_headings[h_pos].level;
                if old_level != level {
                    self.refresh_block_metadata();
                    return;
                }
                let old_digest = fnv1a(&self.cached_headings[h_pos].text);
                let new_digest = fnv1a(&new_text);
                let had_collision = self.cached_headings.iter().enumerate().any(|(i, h)| {
                    i != h_pos && h.level == old_level && fnv1a(&h.text) == old_digest
                });
                let has_collision =
                    self.cached_headings.iter().enumerate().any(|(i, h)| {
                        i != h_pos && h.level == level && fnv1a(&h.text) == new_digest
                    });
                if had_collision || has_collision {
                    self.refresh_block_metadata();
                    return;
                }
                let key = format!("h{level}-{new_digest:016x}-0");
                let key_changed = self.cached_row_keys[idx] != key;
                let heading_changed = key_changed || self.cached_headings[h_pos].text != new_text;
                if key_changed {
                    self.cached_heading_keys
                        .remove(&self.cached_headings[h_pos].key);
                    self.cached_heading_keys.insert(key.clone());
                }
                self.cached_headings[h_pos].text = new_text;
                self.cached_headings[h_pos].key = key.clone();
                self.cached_row_keys[idx] = key;
                if key_changed {
                    self.structure_rev = self.structure_rev.wrapping_add(1);
                }
                if heading_changed {
                    self.headings_rev = self.headings_rev.wrapping_add(1);
                }
                self.blocks.clear_matching_single_block_delta(idx);
            }
            (None, None) => {
                self.blocks.clear_matching_single_block_delta(idx);
            }
            _ => {
                self.refresh_block_metadata();
            }
        }
    }

    pub(crate) fn refresh_block_metadata(&mut self) {
        let delta = self.blocks.take_pending_metadata_delta();
        let old_len = self.cached_row_keys.len();
        let new_len = self.blocks.len();
        let old_vis_len = if self.folded_blocks.is_empty() {
            old_len
        } else {
            self.visible_row_count()
        };
        let fold_caches_consistent =
            self.folded_blocks.is_empty() || self.cached_block_to_visible.len() == old_len;
        let caches_consistent = fold_caches_consistent
            && self.cached_ordered_nums.len() == old_len
            && self.cached_code_indices.len() == old_len
            && self.cached_row_heights.len() == old_vis_len
            && self.cached_row_offsets.len() == old_vis_len + 1
            && self.cached_block_text_stats.len() == old_len;

        match delta {
            PendingMetadataDelta::None if caches_consistent && old_len == new_len => {}
            PendingMetadataDelta::Sparse(mut sparse)
                if caches_consistent
                    && old_len == new_len
                    && sparse.indices.iter().all(|&idx| idx < new_len) =>
            {
                sparse.indices.sort_unstable();
                sparse.indices.dedup();
                self.blocks.refresh_footnote_index_for_delta(
                    &sparse.removed_ids,
                    sparse.indices.iter().copied(),
                );
                self.apply_metadata_sparse(sparse);
            }
            PendingMetadataDelta::Splice(splice)
                if caches_consistent
                    && splice.start <= splice.old_end
                    && splice.old_end <= old_len
                    && splice.start <= splice.new_end
                    && splice.new_end <= new_len
                    && old_len - splice.old_end == new_len - splice.new_end =>
            {
                self.blocks.refresh_footnote_index_for_delta(
                    &splice.removed_ids,
                    splice.start..splice.new_end,
                );
                self.apply_metadata_splice(splice);
            }
            _ => {
                self.blocks.refresh_footnote_index();
                #[cfg(test)]
                {
                    self.full_block_metadata_compute_count += 1;
                }
                let metadata = if self.folded_blocks.is_empty() {
                    compute_block_metadata_with_layout(
                        &self.blocks,
                        self.cached_text_scale,
                        self.cached_prose_width,
                        self.cached_line_height,
                    )
                } else {
                    compute_block_metadata_without_row_layout(&self.blocks)
                };
                self.apply_block_metadata(metadata);
            }
        }
    }

    fn apply_metadata_sparse(&mut self, mut sparse: MetadataSparseDelta) {
        sparse.indices.sort_unstable();
        sparse.indices.dedup();
        let indices = sparse.indices;
        let new_len = self.blocks.len();

        if indices.is_empty() {
            let mut removed_folded = false;
            for id in sparse.removed_ids {
                if !self.blocks.contains_id(id) {
                    if self.folded_blocks.contains(&id) {
                        removed_folded = true;
                    }
                    self.block_revs.remove(&id);
                    self.mermaid_preview_debounce.remove(&id);
                    self.math_preview_debounce.remove(&id);
                    self.block_rects.remove(&id);
                    self.rich_field_doc_rects.remove(&id);
                    self.table_cell_doc_rects.remove(&id);
                    self.table_body_windows.remove(&id);
                    self.block_doc_y.remove(&id);
                }
            }
            if removed_folded {
                self.rebuild_visible_rows(false);
            }
            return;
        }

        let fold_structure_changed = if self.folded_blocks.is_empty() {
            false
        } else {
            let removed_folded = sparse
                .removed_ids
                .iter()
                .any(|id| !self.blocks.contains_id(*id) && self.folded_blocks.contains(id));
            removed_folded
                || indices.iter().any(|&idx| {
                    let old_h = self
                        .cached_headings
                        .binary_search_by_key(&idx, |h| h.block_index)
                        .ok()
                        .map(|pos| {
                            let h = &self.cached_headings[pos];
                            (h.block_id, h.level)
                        });
                    let new_h = self
                        .blocks
                        .heading_info_at(idx)
                        .map(|(id, level, _)| (id, level));
                    if old_h != new_h {
                        return true;
                    }
                    if self
                        .blocks
                        .id_at(idx)
                        .is_some_and(|id| self.folded_blocks.contains(&id))
                    {
                        return true;
                    }
                    if self.cached_block_to_visible[idx].is_none() {
                        let enc_vis = self.visible_index_or_ancestor(idx);
                        if self
                            .cached_visible_blocks
                            .get(enc_vis)
                            .is_some_and(|&enc_b| self.blocks.is_list_at(enc_b))
                        {
                            return true;
                        }
                    }
                    idx > 0
                        && self.cached_block_to_visible[idx - 1].is_none()
                        && self.blocks.is_list_at(idx)
                })
        };

        // 1. Update cached_headings, cached_heading_keys, and cached_row_keys.
        let mut keys_changed = false;
        let mut headings_changed = false;
        let touches_heading = indices.iter().any(|&idx| {
            self.blocks.heading_info_at(idx).is_some()
                || self
                    .cached_headings
                    .binary_search_by_key(&idx, |h| h.block_index)
                    .is_ok()
        });

        if !touches_heading {
            for &idx in &indices {
                let id = self.blocks.id_at(idx).unwrap_or(0);
                let expected = format!("doc-block-{id}");
                if self.cached_row_keys[idx] != expected {
                    self.cached_row_keys[idx] = expected;
                    keys_changed = true;
                }
            }
        } else {
            let old_touched_keys: Vec<(usize, String)> = indices
                .iter()
                .map(|&idx| (idx, self.cached_row_keys[idx].clone()))
                .collect();
            let mut dirty_occ: HashMap<(usize, u64), usize> = HashMap::new();
            let old_headings = std::mem::take(&mut self.cached_headings);
            let mut updated_headings = Vec::with_capacity(old_headings.len() + indices.len());
            let mut h_iter = old_headings.into_iter().peekable();
            let mut i_pos = 0usize;

            while i_pos < indices.len() || h_iter.peek().is_some() {
                match (
                    h_iter.peek().map(|h| h.block_index),
                    indices.get(i_pos).copied(),
                ) {
                    (Some(h_idx), Some(t_idx)) if h_idx < t_idx => {
                        updated_headings.push(h_iter.next().unwrap());
                    }
                    (Some(h_idx), Some(t_idx)) if h_idx == t_idx => {
                        let old_h = h_iter.next().unwrap();
                        if !old_h.key.is_empty() {
                            self.cached_heading_keys.remove(&old_h.key);
                        }
                        dirty_occ
                            .entry((old_h.level, fnv1a(&old_h.text)))
                            .or_insert(0);
                        if let Some((id, level, heading_text)) = self.blocks.heading_info_at(t_idx)
                        {
                            let same_identity = old_h.block_id == id
                                && old_h.level == level
                                && old_h.text == heading_text;
                            if !same_identity {
                                headings_changed = true;
                            }
                            dirty_occ.entry((level, fnv1a(heading_text))).or_insert(0);
                            updated_headings.push(Heading {
                                level,
                                text: heading_text.to_owned(),
                                offset: 0,
                                key: if same_identity {
                                    old_h.key
                                } else {
                                    String::new()
                                },
                                block_id: id,
                                block_index: t_idx,
                            });
                        } else {
                            headings_changed = true;
                        }
                        i_pos += 1;
                    }
                    (_, Some(t_idx)) => {
                        if let Some((id, level, heading_text)) = self.blocks.heading_info_at(t_idx)
                        {
                            headings_changed = true;
                            dirty_occ.entry((level, fnv1a(heading_text))).or_insert(0);
                            updated_headings.push(Heading {
                                level,
                                text: heading_text.to_owned(),
                                offset: 0,
                                key: String::new(),
                                block_id: id,
                                block_index: t_idx,
                            });
                        }
                        i_pos += 1;
                    }
                    (Some(_), None) => {
                        updated_headings.push(h_iter.next().unwrap());
                    }
                    (None, None) => break,
                }
            }
            self.cached_headings = updated_headings;

            for &idx in &indices {
                if self.blocks.heading_info_at(idx).is_none() {
                    let id = self.blocks.id_at(idx).unwrap_or(0);
                    let expected = format!("doc-block-{id}");
                    if self.cached_row_keys[idx] != expected {
                        self.cached_row_keys[idx] = expected;
                    }
                }
            }

            if !dirty_occ.is_empty() {
                for h in &self.cached_headings {
                    if !h.key.is_empty() && dirty_occ.contains_key(&(h.level, fnv1a(&h.text))) {
                        self.cached_heading_keys.remove(&h.key);
                    }
                }
                for h in &mut self.cached_headings {
                    let digest = fnv1a(&h.text);
                    if let Some(occ) = dirty_occ.get_mut(&(h.level, digest)) {
                        let key = format!("h{}-{:016x}-{}", h.level, digest, *occ);
                        *occ += 1;
                        self.cached_heading_keys.insert(key.clone());
                        if h.key != key {
                            h.key = key;
                            headings_changed = true;
                        }
                        if self.cached_row_keys[h.block_index] != h.key {
                            self.cached_row_keys[h.block_index] = h.key.clone();
                            if indices.binary_search(&h.block_index).is_err() {
                                keys_changed = true;
                            }
                        }
                    }
                }
            }

            if !keys_changed
                && old_touched_keys
                    .iter()
                    .any(|(idx, old_key)| self.cached_row_keys[*idx] != *old_key)
            {
                keys_changed = true;
            }
        }

        // 2. Update cached_code_indices (O(K) no-op when code-ness is unchanged).
        if let Some(&first_code_change) = indices
            .iter()
            .find(|&&idx| self.cached_code_indices[idx].is_some() != self.blocks.is_code_at(idx))
        {
            let mut code_counter = self.cached_code_indices[..first_code_change]
                .iter()
                .rev()
                .find_map(|&c| c)
                .map_or(0, |n| n + 1);
            for idx in first_code_change..new_len {
                if self.blocks.is_code_at(idx) {
                    self.cached_code_indices[idx] = Some(code_counter);
                    code_counter += 1;
                } else {
                    self.cached_code_indices[idx] = None;
                }
            }
        }

        // 2b. Update cached_image_blocks and invalidate cached_image_key_index for touched indices.
        let touches_image = indices.iter().any(|&idx| {
            self.blocks.image_info_at(idx).is_some()
                || self
                    .cached_image_blocks
                    .binary_search_by_key(&idx, |b| b.block_index)
                    .is_ok()
        });
        if touches_image {
            let old_images = std::mem::take(&mut self.cached_image_blocks);
            let mut updated_images = Vec::with_capacity(old_images.len() + indices.len());
            let mut img_iter = old_images.into_iter().peekable();
            let mut i_pos = 0usize;

            while i_pos < indices.len() || img_iter.peek().is_some() {
                match (
                    img_iter.peek().map(|b| b.block_index),
                    indices.get(i_pos).copied(),
                ) {
                    (Some(img_idx), Some(t_idx)) if img_idx < t_idx => {
                        updated_images.push(img_iter.next().unwrap());
                    }
                    (Some(img_idx), Some(t_idx)) if img_idx == t_idx => {
                        let _ = img_iter.next();
                        if let Some((block_id, _, _)) = self.blocks.image_info_at(t_idx) {
                            updated_images.push(CachedImageBlock {
                                block_index: t_idx,
                                block_id,
                            });
                        }
                        i_pos += 1;
                    }
                    (_, Some(t_idx)) => {
                        if let Some((block_id, _, _)) = self.blocks.image_info_at(t_idx) {
                            updated_images.push(CachedImageBlock {
                                block_index: t_idx,
                                block_id,
                            });
                        }
                        i_pos += 1;
                    }
                    (Some(_), None) => {
                        updated_images.push(img_iter.next().unwrap());
                    }
                    (None, None) => break,
                }
            }

            self.cached_image_blocks = updated_images;
            self.cached_image_key_index = None;
        }

        // 3. Update cached_ordered_nums only for list runs touched by indices.
        let mut covered_end = 0usize;
        for &idx in &indices {
            if idx < covered_end {
                continue;
            }
            let touches_list = self.blocks.is_list_at(idx)
                || self.cached_ordered_nums[idx].is_some()
                || (idx > 0 && self.blocks.is_list_at(idx - 1))
                || (idx + 1 < new_len && self.blocks.is_list_at(idx + 1));
            if touches_list {
                covered_end = self.blocks.update_ordered_numbers_range(
                    &mut self.cached_ordered_nums,
                    idx,
                    idx + 1,
                );
            }
        }

        // 4. Update cached_row_heights for visible touched indices (and adjacent gap neighbor)
        // and recompute cached_row_offsets once from the earliest height-changed visible row.
        if !fold_structure_changed {
            let scale = self.cached_text_scale;
            let prose_width = self.cached_prose_width;
            let line_height = self.cached_line_height;
            let mut earliest_height_change: Option<usize> = None;
            let mut last_height_idx: Option<usize> = None;
            for &idx in &indices {
                let candidates = [Some(idx), (idx + 1 < new_len).then_some(idx + 1)];
                for cand in candidates.into_iter().flatten() {
                    if last_height_idx.is_some_and(|prev| cand <= prev) {
                        continue;
                    }
                    last_height_idx = Some(cand);
                    let Some(vis_idx) = self.visible_index_for_block(cand) else {
                        continue;
                    };
                    let new_h = self.blocks.estimate_slot_height_with_layout(
                        cand,
                        false,
                        scale,
                        prose_width,
                        line_height,
                    );
                    if self.cached_row_heights[vis_idx].to_bits() != new_h.to_bits() {
                        self.cached_row_heights[vis_idx] = new_h;
                        if earliest_height_change.is_none() {
                            earliest_height_change = Some(vis_idx);
                        }
                    }
                }
            }
            if let Some(first_changed) = earliest_height_change {
                recompute_row_offsets_from(
                    &mut self.cached_row_offsets,
                    &self.cached_row_heights,
                    first_changed,
                );
            }
        }

        // 4b. Update cached_block_text_stats and cached_text_stats for touched indices only.
        let mut total_stats = self.cached_text_stats.get();
        for &idx in &indices {
            let old_stats = self.cached_block_text_stats[idx];
            let new_stats = self.blocks.slot_text_stats(idx);
            if new_stats != old_stats {
                total_stats.sub_assign(old_stats);
                total_stats.add_assign(new_stats);
                self.cached_block_text_stats[idx] = new_stats;
            }
        }
        self.cached_text_stats.set(total_stats);
        self.cached_source_stats_dirty.set(false);

        // 5. Update structure_rev, headings_rev, and prune only removed block IDs.
        if keys_changed {
            self.structure_rev = self.structure_rev.wrapping_add(1);
        }
        if headings_changed {
            self.headings_rev = self.headings_rev.wrapping_add(1);
        }
        for id in sparse.removed_ids {
            if !self.blocks.contains_id(id) {
                self.block_revs.remove(&id);
                self.mermaid_preview_debounce.remove(&id);
                self.math_preview_debounce.remove(&id);
                self.block_rects.remove(&id);
                self.rich_field_doc_rects.remove(&id);
                self.table_cell_doc_rects.remove(&id);
                self.table_body_windows.remove(&id);
                self.block_doc_y.remove(&id);
            }
        }
        if fold_structure_changed {
            self.rebuild_visible_rows(false);
        }
    }

    fn apply_metadata_splice(&mut self, splice: MetadataSpliceDelta) {
        enum SpliceFoldMode {
            Unfolded,
            CleanlyVisible { vis_start: usize },
            CleanlyHidden,
            Rebuild,
        }

        let start = splice.start;
        let old_end = splice.old_end;
        let new_end = splice.new_end;
        let old_len = self.cached_row_keys.len();
        let new_len = self.blocks.len();
        let index_delta = new_end as isize - old_end as isize;
        let same_len = old_end == new_end;

        // 1. Update cached_headings and cached_row_keys.
        let h_start = self
            .cached_headings
            .partition_point(|h| h.block_index < start);
        let h_old_end = self
            .cached_headings
            .partition_point(|h| h.block_index < old_end);

        let mut dirty_occ: HashMap<(usize, u64), usize> = HashMap::new();
        for h in &self.cached_headings[h_start..h_old_end] {
            if !h.key.is_empty() {
                self.cached_heading_keys.remove(&h.key);
            }
            dirty_occ.entry((h.level, fnv1a(&h.text))).or_insert(0);
        }

        let mut new_headings = Vec::new();
        for idx in start..new_end {
            if let Some((id, level, heading_text)) = self.blocks.heading_info_at(idx) {
                let digest = fnv1a(heading_text);
                dirty_occ.entry((level, digest)).or_insert(0);
                new_headings.push(Heading {
                    level,
                    text: heading_text.to_owned(),
                    offset: 0,
                    key: String::new(),
                    block_id: id,
                    block_index: idx,
                });
            }
        }

        let splice_fold_mode = if self.folded_blocks.is_empty() {
            SpliceFoldMode::Unfolded
        } else {
            let removed_folded = splice
                .removed_ids
                .iter()
                .any(|id| !self.blocks.contains_id(*id) && self.folded_blocks.contains(id));
            let touches_heading = h_start != h_old_end || !new_headings.is_empty();
            let touches_folded_block = (start..new_end).any(|idx| {
                self.blocks
                    .id_at(idx)
                    .is_some_and(|id| self.folded_blocks.contains(&id))
            });
            let immediately_after_folded_header = start > 0
                && self
                    .blocks
                    .id_at(start - 1)
                    .is_some_and(|id| self.folded_blocks.contains(&id));

            if removed_folded
                || touches_heading
                || touches_folded_block
                || immediately_after_folded_header
            {
                SpliceFoldMode::Rebuild
            } else if start < old_end {
                let all_visible = self.cached_block_to_visible[start..old_end]
                    .iter()
                    .all(Option::is_some);
                let all_hidden = self.cached_block_to_visible[start..old_end]
                    .iter()
                    .all(Option::is_none);
                if all_visible {
                    let after_hidden_fold =
                        start > 0 && self.cached_block_to_visible[start - 1].is_none();
                    if after_hidden_fold
                        && (start == new_end
                            || (start..new_end).any(|idx| self.blocks.is_list_at(idx)))
                    {
                        SpliceFoldMode::Rebuild
                    } else if let Some(vis_start) = self.cached_block_to_visible[start] {
                        SpliceFoldMode::CleanlyVisible { vis_start }
                    } else {
                        SpliceFoldMode::Rebuild
                    }
                } else if all_hidden {
                    let enc_vis = self.visible_index_or_ancestor(start);
                    if self
                        .cached_visible_blocks
                        .get(enc_vis)
                        .is_some_and(|&enc_b| self.blocks.is_list_at(enc_b))
                    {
                        SpliceFoldMode::Rebuild
                    } else {
                        SpliceFoldMode::CleanlyHidden
                    }
                } else {
                    SpliceFoldMode::Rebuild
                }
            } else {
                // Pure insertion at `start == old_end`.
                let prev_hidden = start > 0 && self.cached_block_to_visible[start - 1].is_none();
                let next_hidden = start < old_len && self.cached_block_to_visible[start].is_none();
                if next_hidden {
                    let enc_vis = self.visible_index_or_ancestor(start);
                    if self
                        .cached_visible_blocks
                        .get(enc_vis)
                        .is_some_and(|&enc_b| self.blocks.is_list_at(enc_b))
                    {
                        SpliceFoldMode::Rebuild
                    } else {
                        SpliceFoldMode::CleanlyHidden
                    }
                } else if prev_hidden {
                    SpliceFoldMode::Rebuild
                } else {
                    let vis_start = if start < old_len {
                        self.cached_block_to_visible[start]
                            .unwrap_or(self.cached_visible_blocks.len())
                    } else {
                        self.cached_visible_blocks.len()
                    };
                    SpliceFoldMode::CleanlyVisible { vis_start }
                }
            }
        };

        let mut headings_changed = (h_old_end - h_start) != new_headings.len();
        if !headings_changed {
            for (old_h, new_h) in self.cached_headings[h_start..h_old_end]
                .iter()
                .zip(new_headings.iter_mut())
            {
                if old_h.level == new_h.level
                    && old_h.text == new_h.text
                    && old_h.block_id == new_h.block_id
                {
                    new_h.key = old_h.key.clone();
                } else {
                    headings_changed = true;
                }
            }
        }

        if index_delta != 0 {
            for h in &mut self.cached_headings[h_old_end..] {
                h.block_index = (h.block_index as isize + index_delta) as usize;
            }
        }
        if h_start != h_old_end || !new_headings.is_empty() {
            self.cached_headings
                .splice(h_start..h_old_end, new_headings);
        }

        let mut keys_changed = !same_len;
        let old_keys = if same_len && !dirty_occ.is_empty() {
            Some(self.cached_row_keys[start..old_end].to_vec())
        } else {
            None
        };

        if same_len {
            for idx in start..new_end {
                if self.blocks.heading_info_at(idx).is_none() {
                    let id = self.blocks.id_at(idx).unwrap_or(0);
                    let expected = format!("doc-block-{id}");
                    if self.cached_row_keys[idx] != expected {
                        self.cached_row_keys[idx] = expected;
                        if dirty_occ.is_empty() {
                            keys_changed = true;
                        }
                    }
                }
            }
        } else {
            let new_keys = (start..new_end).map(|idx| {
                if self.blocks.heading_info_at(idx).is_some() {
                    String::new()
                } else {
                    let id = self.blocks.id_at(idx).unwrap_or(0);
                    format!("doc-block-{id}")
                }
            });
            self.cached_row_keys.splice(start..old_end, new_keys);
        }

        if !dirty_occ.is_empty() {
            for h in &self.cached_headings {
                if !h.key.is_empty() && dirty_occ.contains_key(&(h.level, fnv1a(&h.text))) {
                    self.cached_heading_keys.remove(&h.key);
                }
            }
            for h in &mut self.cached_headings {
                let digest = fnv1a(&h.text);
                if let Some(occ) = dirty_occ.get_mut(&(h.level, digest)) {
                    let key = format!("h{}-{:016x}-{}", h.level, digest, *occ);
                    *occ += 1;
                    self.cached_heading_keys.insert(key.clone());
                    if h.key != key {
                        h.key = key;
                        headings_changed = true;
                    }
                    if self.cached_row_keys[h.block_index] != h.key {
                        self.cached_row_keys[h.block_index] = h.key.clone();
                        if h.block_index < start || h.block_index >= new_end {
                            keys_changed = true;
                        }
                    }
                }
            }
        }

        if let Some(old_keys) = old_keys
            && !keys_changed
            && self.cached_row_keys[start..new_end] != old_keys[..]
        {
            keys_changed = true;
        }

        // 2. Update cached_code_indices.
        let old_code_count = self.cached_code_indices[start..old_end]
            .iter()
            .filter(|c| c.is_some())
            .count();
        let new_code_count = (start..new_end)
            .filter(|&idx| self.blocks.is_code_at(idx))
            .count();

        if old_code_count == 0 && new_code_count == 0 {
            if !same_len {
                self.cached_code_indices
                    .splice(start..old_end, std::iter::repeat_n(None, new_end - start));
            }
        } else {
            let mut code_counter = if new_code_count > 0 {
                self.cached_code_indices[..start]
                    .iter()
                    .rev()
                    .find_map(|&c| c)
                    .map_or(0, |n| n + 1)
            } else {
                0
            };
            if same_len {
                for idx in start..new_end {
                    if self.blocks.is_code_at(idx) {
                        self.cached_code_indices[idx] = Some(code_counter);
                        code_counter += 1;
                    } else {
                        self.cached_code_indices[idx] = None;
                    }
                }
            } else {
                let mut new_code_slice = Vec::with_capacity(new_end - start);
                for idx in start..new_end {
                    if self.blocks.is_code_at(idx) {
                        new_code_slice.push(Some(code_counter));
                        code_counter += 1;
                    } else {
                        new_code_slice.push(None);
                    }
                }
                self.cached_code_indices
                    .splice(start..old_end, new_code_slice);
            }
            let code_delta = new_code_count as isize - old_code_count as isize;
            if code_delta != 0 {
                for n in self.cached_code_indices[new_end..].iter_mut().flatten() {
                    *n = (*n as isize + code_delta) as usize;
                }
            }
        }

        // 2b. Update cached_image_blocks incrementally.
        let img_start = self
            .cached_image_blocks
            .partition_point(|b| b.block_index < start);
        let img_old_end = self
            .cached_image_blocks
            .partition_point(|b| b.block_index < old_end);
        let mut new_images = Vec::new();
        for idx in start..new_end {
            if let Some((block_id, _, _)) = self.blocks.image_info_at(idx) {
                new_images.push(CachedImageBlock {
                    block_index: idx,
                    block_id,
                });
            }
        }
        if index_delta != 0 {
            for entry in &mut self.cached_image_blocks[img_old_end..] {
                entry.block_index = (entry.block_index as isize + index_delta) as usize;
            }
        }
        if img_start != img_old_end || !new_images.is_empty() {
            self.cached_image_blocks
                .splice(img_start..img_old_end, new_images);
            self.cached_image_key_index = None;
        }

        // 3. Update cached_ordered_nums across the contiguous list run touching start..new_end.
        if !same_len {
            self.cached_ordered_nums
                .splice(start..old_end, std::iter::repeat_n(None, new_end - start));
        }
        self.blocks
            .update_ordered_numbers_range(&mut self.cached_ordered_nums, start, new_end);

        // 4. Update visible fold caches, cached_row_heights, and cached_row_offsets.
        let scale = self.cached_text_scale;
        let prose_width = self.cached_prose_width;
        let line_height = self.cached_line_height;
        match splice_fold_mode {
            SpliceFoldMode::Unfolded => {
                let height_end = (new_end + 1).min(new_len);
                let mut heights_changed = !same_len;
                if same_len {
                    for idx in start..height_end {
                        let new_h = self.blocks.estimate_slot_height_with_layout(
                            idx,
                            false,
                            scale,
                            prose_width,
                            line_height,
                        );
                        if self.cached_row_heights[idx].to_bits() != new_h.to_bits() {
                            self.cached_row_heights[idx] = new_h;
                            heights_changed = true;
                        }
                    }
                } else {
                    let new_heights: Vec<f32> = (start..new_end)
                        .map(|idx| {
                            self.blocks.estimate_slot_height_with_layout(
                                idx,
                                false,
                                scale,
                                prose_width,
                                line_height,
                            )
                        })
                        .collect();
                    self.cached_row_heights.splice(start..old_end, new_heights);
                    if new_end < new_len {
                        self.cached_row_heights[new_end] =
                            self.blocks.estimate_slot_height_with_layout(
                                new_end,
                                false,
                                scale,
                                prose_width,
                                line_height,
                            );
                    }
                }

                if heights_changed {
                    recompute_row_offsets_from(
                        &mut self.cached_row_offsets,
                        &self.cached_row_heights,
                        start,
                    );
                }
            }
            SpliceFoldMode::CleanlyVisible { vis_start } => {
                let vis_old_end = vis_start + (old_end - start);
                let vis_new_end = vis_start + (new_end - start);
                if !same_len {
                    for b_idx in &mut self.cached_visible_blocks[vis_old_end..] {
                        *b_idx = (*b_idx as isize + index_delta) as usize;
                    }
                    self.cached_visible_blocks
                        .splice(vis_start..vis_old_end, start..new_end);
                    self.cached_visible_folded_counts.splice(
                        vis_start..vis_old_end,
                        std::iter::repeat_n(0, new_end - start),
                    );
                    for slot in self.cached_block_to_visible[old_end..].iter_mut().flatten() {
                        *slot = (*slot as isize + index_delta) as usize;
                    }
                    self.cached_block_to_visible
                        .splice(start..old_end, (vis_start..vis_new_end).map(Some));
                }

                let mut heights_changed = !same_len;
                if same_len {
                    for idx in start..new_end {
                        let vis_idx = vis_start + (idx - start);
                        let new_h = self.blocks.estimate_slot_height_with_layout(
                            idx,
                            false,
                            scale,
                            prose_width,
                            line_height,
                        );
                        if self.cached_row_heights[vis_idx].to_bits() != new_h.to_bits() {
                            self.cached_row_heights[vis_idx] = new_h;
                            heights_changed = true;
                        }
                    }
                    if new_end < new_len
                        && let Some(vis_next) = self.visible_index_for_block(new_end)
                    {
                        let new_h = self.blocks.estimate_slot_height_with_layout(
                            new_end,
                            false,
                            scale,
                            prose_width,
                            line_height,
                        );
                        if self.cached_row_heights[vis_next].to_bits() != new_h.to_bits() {
                            self.cached_row_heights[vis_next] = new_h;
                            heights_changed = true;
                        }
                    }
                } else {
                    let new_heights: Vec<f32> = (start..new_end)
                        .map(|idx| {
                            self.blocks.estimate_slot_height_with_layout(
                                idx,
                                false,
                                scale,
                                prose_width,
                                line_height,
                            )
                        })
                        .collect();
                    self.cached_row_heights
                        .splice(vis_start..vis_old_end, new_heights);
                    if new_end < new_len
                        && let Some(vis_next) = self.visible_index_for_block(new_end)
                    {
                        self.cached_row_heights[vis_next] =
                            self.blocks.estimate_slot_height_with_layout(
                                new_end,
                                false,
                                scale,
                                prose_width,
                                line_height,
                            );
                    }
                }

                if heights_changed {
                    recompute_row_offsets_from(
                        &mut self.cached_row_offsets,
                        &self.cached_row_heights,
                        vis_start,
                    );
                }
            }
            SpliceFoldMode::CleanlyHidden => {
                if !same_len {
                    let enc_vis = self.visible_index_or_ancestor(start);
                    if let Some(count) = self.cached_visible_folded_counts.get_mut(enc_vis) {
                        *count = (*count as isize + index_delta) as usize;
                    }
                    let vis_after = self.cached_visible_blocks.partition_point(|&b| b < old_end);
                    for b_idx in &mut self.cached_visible_blocks[vis_after..] {
                        *b_idx = (*b_idx as isize + index_delta) as usize;
                    }
                    self.cached_block_to_visible
                        .splice(start..old_end, std::iter::repeat_n(None, new_end - start));
                }
                if new_end < new_len
                    && let Some(vis_next) = self.visible_index_for_block(new_end)
                {
                    let new_h = self.blocks.estimate_slot_height_with_layout(
                        new_end,
                        false,
                        scale,
                        prose_width,
                        line_height,
                    );
                    if self.cached_row_heights[vis_next].to_bits() != new_h.to_bits() {
                        self.cached_row_heights[vis_next] = new_h;
                        recompute_row_offsets_from(
                            &mut self.cached_row_offsets,
                            &self.cached_row_heights,
                            vis_next,
                        );
                    }
                }
            }
            SpliceFoldMode::Rebuild => {}
        }

        // 4b. Update cached_block_text_stats and cached_text_stats for start..old_end -> start..new_end.
        let mut total_stats = self.cached_text_stats.get();
        for &old_stats in &self.cached_block_text_stats[start..old_end] {
            total_stats.sub_assign(old_stats);
        }
        if same_len {
            for idx in start..new_end {
                let new_stats = self.blocks.slot_text_stats(idx);
                self.cached_block_text_stats[idx] = new_stats;
                total_stats.add_assign(new_stats);
            }
        } else {
            let mut new_stats_slice = Vec::with_capacity(new_end - start);
            for idx in start..new_end {
                let new_stats = self.blocks.slot_text_stats(idx);
                total_stats.add_assign(new_stats);
                new_stats_slice.push(new_stats);
            }
            self.cached_block_text_stats
                .splice(start..old_end, new_stats_slice);
        }
        self.cached_text_stats.set(total_stats);
        self.cached_source_stats_dirty.set(false);

        // 5. Update structure_rev, headings_rev, and prune only removed block IDs.
        if keys_changed {
            self.structure_rev = self.structure_rev.wrapping_add(1);
        }
        if headings_changed {
            self.headings_rev = self.headings_rev.wrapping_add(1);
        }
        for id in splice.removed_ids {
            if !self.blocks.contains_id(id) {
                self.block_revs.remove(&id);
                self.mermaid_preview_debounce.remove(&id);
                self.math_preview_debounce.remove(&id);
                self.block_rects.remove(&id);
                self.rich_field_doc_rects.remove(&id);
                self.table_cell_doc_rects.remove(&id);
                self.table_body_windows.remove(&id);
                self.block_doc_y.remove(&id);
            }
        }
        if matches!(splice_fold_mode, SpliceFoldMode::Rebuild) {
            self.rebuild_visible_rows(false);
        }
    }

    pub(crate) fn apply_block_metadata(&mut self, metadata: BlockMetadata) {
        self.blocks.clear_pending_metadata_delta();
        let keys_changed = self.cached_row_keys != metadata.row_keys;
        let headings_changed = !headings_identity_equal(&self.cached_headings, &metadata.headings);
        self.cached_headings = metadata.headings;
        self.cached_heading_keys = metadata.heading_keys;
        self.cached_row_keys = metadata.row_keys;
        self.cached_ordered_nums = metadata.ordered_nums;
        self.cached_code_indices = metadata.code_indices;
        self.cached_image_blocks = metadata.image_blocks;
        self.cached_image_key_index = None;
        self.cached_row_heights = metadata.row_heights;
        self.cached_row_offsets = metadata.row_offsets;
        self.cached_block_text_stats = metadata.block_text_stats;
        self.cached_text_stats.set(metadata.total_text_stats);
        self.cached_source_stats_dirty.set(false);
        self.cached_source_headings_dirty = false;
        self.source_metadata_debounce_at = None;
        if headings_changed {
            self.headings_rev = self.headings_rev.wrapping_add(1);
        }
        if keys_changed {
            self.structure_rev = self.structure_rev.wrapping_add(1);
            self.block_revs.retain(|id, _| self.blocks.contains_id(*id));
            self.mermaid_preview_debounce
                .retain(|id, _| self.blocks.contains_id(*id));
            self.math_preview_debounce
                .retain(|id, _| self.blocks.contains_id(*id));
            self.block_rects
                .retain(|id, _| self.blocks.contains_id(*id));
            self.rich_field_doc_rects
                .retain(|id, _| self.blocks.contains_id(*id));
            self.table_cell_doc_rects
                .retain(|id, _| self.blocks.contains_id(*id));
            self.table_body_windows
                .retain(|id, _| self.blocks.contains_id(*id));
            self.block_doc_y
                .retain(|id, _| self.blocks.contains_id(*id));
        }
        if !self.folded_blocks.is_empty() {
            self.rebuild_visible_rows(false);
        } else {
            self.cached_visible_blocks.clear();
            self.cached_visible_folded_counts.clear();
            self.cached_block_to_visible.clear();
        }
    }

    #[cfg(test)]
    pub(crate) fn sync_text_scale(&mut self, scale: f32) -> bool {
        self.sync_layout_metrics(scale, self.cached_prose_width, self.cached_line_height)
    }

    pub(crate) fn sync_layout_metrics(
        &mut self,
        scale: f32,
        prose_width: crate::settings::ProseWidth,
        line_height: f32,
    ) -> bool {
        let scale = sanitize_effective_text_scale(scale);
        let line_height = crate::settings::sanitize_line_height(line_height);
        if (self.cached_text_scale - scale).abs() < 1e-4
            && self.cached_prose_width == prose_width
            && (self.cached_line_height - line_height).abs() < 1e-4
        {
            return false;
        }
        self.set_cached_text_scale(scale);
        self.cached_prose_width = prose_width;
        self.cached_line_height = line_height;
        self.block_rects.clear();
        self.rich_field_doc_rects.clear();
        self.table_cell_doc_rects.clear();
        self.table_body_windows.clear();
        self.block_doc_y.clear();
        self.last_prune_canvas_y = None;
        if self.mode.shows_preview() {
            if self.folded_blocks.is_empty() {
                let row_heights =
                    self.blocks
                        .all_row_heights_with_layout(scale, prose_width, line_height);
                self.cached_row_heights = row_heights;
                recompute_row_offsets_from(
                    &mut self.cached_row_offsets,
                    &self.cached_row_heights,
                    0,
                );
            } else {
                self.rebuild_visible_rows(false);
            }
            self.structure_rev = self.structure_rev.wrapping_add(1);
        }
        true
    }

    pub(crate) fn active_heading_key(&self) -> Option<&str> {
        if let Some(active) = self.active_heading.as_deref()
            && self.cached_heading_keys.contains(active)
        {
            return Some(active);
        }
        self.cached_headings.first().map(|h| h.key.as_str())
    }

    pub(crate) fn update_active_heading_from_scroll(&mut self) -> bool {
        if self.cached_headings.is_empty() {
            let changed = self.active_heading.is_some();
            self.active_heading = None;
            return changed;
        }
        let reading_doc_y = (scaled_titlebar_height(self.cached_text_scale)
            + OUTLINE_SCROLL_SPY_OFFSET)
            - self.canvas_y;
        let heading_doc_y = |h: &Heading| {
            self.block_doc_y
                .get(&h.block_id)
                .copied()
                .unwrap_or_else(|| {
                    let vis_idx = self.visible_index_or_ancestor(h.block_index);
                    48.0 + self.cached_row_offsets.get(vis_idx).copied().unwrap_or(0.0)
                })
        };
        let split = self
            .cached_headings
            .partition_point(|h| heading_doc_y(h) <= reading_doc_y);
        let chosen = &self.cached_headings[split.saturating_sub(1)];
        if self.active_heading.as_deref() == Some(chosen.key.as_str()) {
            false
        } else {
            self.active_heading = Some(chosen.key.clone());
            true
        }
    }

    pub(crate) fn is_small_document_for_inline_fingerprint(&self) -> bool {
        match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES
            }
            DocumentMode::Preview => self.blocks.len() <= INLINE_FINGERPRINT_MAX_BLOCKS,
        }
    }

    pub(crate) fn needs_dirty_reconcile(&self) -> bool {
        self.dirty_reconcile_pending || self.dirty_reconcile_in_flight.is_some()
    }

    pub(crate) fn fingerprint_snapshot(&mut self) -> Arc<FingerprintSnapshot> {
        match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                let text = match &self.cached_source_snapshot {
                    Some((rev, text)) if *rev == self.edit_rev => Arc::clone(text),
                    _ => {
                        let text: Arc<str> = Arc::from(self.edit.text.as_str());
                        self.cached_source_snapshot = Some((self.edit_rev, Arc::clone(&text)));
                        text
                    }
                };
                Arc::new(FingerprintSnapshot::Source {
                    text,
                    line_ending: self.line_ending,
                })
            }
            DocumentMode::Preview => match &self.cached_preview_snapshot {
                Some((rev, ending, snapshot))
                    if *rev == self.edit_rev && *ending == self.line_ending =>
                {
                    Arc::clone(snapshot)
                }
                _ => {
                    let snapshot = Arc::new(self.blocks.fingerprint_snapshot(self.line_ending));
                    self.cached_preview_snapshot =
                        Some((self.edit_rev, self.line_ending, Arc::clone(&snapshot)));
                    snapshot
                }
            },
        }
    }

    pub(crate) fn prepare_async_dirty_reconcile(&mut self) -> (u64, u64, Arc<FingerprintSnapshot>) {
        self.dirty_reconcile_gen = self.dirty_reconcile_gen.wrapping_add(1);
        let edit_rev = self.edit_rev;
        let generation = self.dirty_reconcile_gen;
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        self.dirty_reconcile_in_flight = Some((edit_rev, generation));
        let snapshot = self.fingerprint_snapshot();
        (edit_rev, generation, snapshot)
    }

    pub(crate) fn apply_dirty_fingerprint(
        &mut self,
        edit_rev: u64,
        generation: u64,
        cur_fp: ContentFingerprint,
    ) -> bool {
        if self.edit_rev != edit_rev
            || self.dirty_reconcile_in_flight != Some((edit_rev, generation))
        {
            return false;
        }
        self.dirty_reconcile_in_flight = None;
        let prev_dirty = self.cached_dirty;
        let dirty = cur_fp != self.saved_fingerprint;
        self.cached_dirty = dirty;
        if !dirty {
            self.saved_rev = Some(self.edit_rev);
        } else if self.saved_rev == Some(self.edit_rev) {
            self.saved_rev = None;
        }
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        prev_dirty != dirty
    }

    pub(crate) fn reconcile_dirty_flag(&mut self) {
        let cur_fp = match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                fingerprint_str_with_ending(&self.edit.text, self.line_ending)
            }
            DocumentMode::Preview => self
                .blocks
                .content_fingerprint_with_ending(self.line_ending),
        };
        let dirty = cur_fp != self.saved_fingerprint;
        self.cached_dirty = dirty;
        if !dirty {
            self.saved_rev = Some(self.edit_rev);
        } else if self.saved_rev == Some(self.edit_rev) {
            self.saved_rev = None;
        }
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        self.dirty_reconcile_in_flight = None;
    }

    pub(crate) fn refresh_dirty_after_edit(&mut self) {
        self.cached_source_snapshot = None;
        self.cached_preview_snapshot = None;
        self.dirty_reconcile_in_flight = None;
        if self.saved_rev == Some(self.edit_rev) {
            self.cached_dirty = false;
            self.dirty_reconcile_pending = false;
            self.dirty_reconcile_at = None;
            return;
        }
        if self.is_small_document_for_inline_fingerprint() {
            self.reconcile_dirty_flag();
        } else if self.mode.uses_source_buffer()
            && self.line_ending == LineEnding::Lf
            && self.edit.text.len() != self.saved_fingerprint.byte_len()
        {
            self.cached_dirty = true;
            self.dirty_reconcile_pending = false;
            self.dirty_reconcile_at = None;
        } else {
            self.cached_dirty = true;
            self.dirty_reconcile_pending = true;
            self.dirty_reconcile_at = None;
        }
    }

    pub(crate) fn update_dirty_flag(&mut self) {
        self.reconcile_dirty_flag();
    }

    pub(crate) fn apply_rewritten_markdown(
        &mut self,
        new_markdown: String,
        tx: Option<&mut Tx>,
    ) -> bool {
        match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                if self.edit.text == new_markdown {
                    return false;
                }
                let before_rev = self.edit_rev;
                let before_focus = self.current_focus_anchor();
                let (start, removed, inserted) =
                    history::diff_source_text(&self.edit.text, &new_markdown);
                if removed.is_empty() && inserted.is_empty() {
                    return false;
                }
                let prev_anchor = self.edit.anchor;
                let prev_focus = self.edit.focus;
                let prev_focused = self.edit.focused;
                let mut next_edit = TextEdit::new(new_markdown);
                let max_len = next_edit.text.len();
                next_edit.anchor = next_edit.text.floor_char_boundary(prev_anchor.min(max_len));
                next_edit.focus = next_edit.text.floor_char_boundary(prev_focus.min(max_len));
                next_edit.focused = prev_focused;
                self.edit = next_edit;
                self.pending_source_snapshot = None;
                self.mark_source_modified();
                if let Some(tx) = tx {
                    self.schedule_source_metadata_debounce(tx);
                    self.schedule_split_preview_sync(Some(tx));
                } else {
                    self.schedule_split_preview_sync(None);
                }
                self.history.push(history::HistoryEntry {
                    before_rev,
                    after_rev: self.edit_rev,
                    op: history::HistoryOp::SourceText {
                        start,
                        removed,
                        inserted,
                    },
                    before_focus,
                    after_focus: self.current_focus_anchor(),
                    coalesce_key: None,
                    timestamp_ms: now_ms(),
                });
                true
            }
            DocumentMode::Preview => {
                let current_md = self.blocks.to_markdown();
                if current_md == new_markdown {
                    return false;
                }
                let before_rev = self.edit_rev;
                let before_focus = self.current_focus_anchor();
                let before: Vec<BlockSlotSnapshot> = (0..self.blocks.len())
                    .filter_map(|i| self.blocks.snapshot_block(i).map(BlockSlotSnapshot::Edited))
                    .collect();
                let new_blocks = BlockStore::from_markdown(new_markdown, &mut self.next_block_id);
                let after: Vec<BlockSlotSnapshot> = (0..new_blocks.len())
                    .filter_map(|i| new_blocks.snapshot_block(i).map(BlockSlotSnapshot::Edited))
                    .collect();
                self.blocks
                    .splice_slots(0, self.blocks.len(), after.clone());
                self.pending_edit_snapshot = None;
                self.clear_layout_caches();
                self.block_revs.clear();
                self.spellcheck.invalidate();
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.history.push(history::HistoryEntry {
                    before_rev,
                    after_rev: self.edit_rev,
                    op: history::HistoryOp::SpliceBlocks {
                        index: 0,
                        before,
                        after,
                    },
                    before_focus,
                    after_focus: self.current_focus_anchor(),
                    coalesce_key: None,
                    timestamp_ms: now_ms(),
                });
                true
            }
        }
    }

    pub(crate) fn mark_clean_after_link_rewrite(&mut self) {
        let fp = match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                fingerprint_str_with_ending(&self.edit.text, self.line_ending)
            }
            DocumentMode::Preview => self
                .blocks
                .content_fingerprint_with_ending(self.line_ending),
        };
        self.saved_fingerprint = fp;
        self.saved_rev = Some(self.edit_rev);
        self.cached_dirty = false;
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        self.dirty_reconcile_in_flight = None;
        self.dismissed_external_fingerprint = None;
        if matches!(self.notice, Some(DocumentNotice::ExternalChange { .. })) {
            self.notice = None;
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.cached_dirty
    }

    pub(crate) fn markdown_text(&self) -> String {
        match self.mode {
            DocumentMode::Source | DocumentMode::Split => self.edit.text.clone(),
            DocumentMode::Preview => self.blocks.to_markdown(),
        }
    }

    pub(crate) fn clear_history(&mut self) {
        self.history.clear();
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
    }

    pub(crate) fn current_focus_anchor(&self) -> Option<history::FocusAnchor> {
        if self.mode.uses_source_buffer() {
            return Some(history::FocusAnchor::Source {
                anchor: self.edit.anchor.min(self.edit.text.len()),
                caret: self.edit.focus.min(self.edit.text.len()),
            });
        }
        let fid = self.focused_block?;
        self.blocks
            .with_block_by_id(fid, self.focused_block, |block| match block {
                EditorBlock::Rich { edit, .. } => Some(history::FocusAnchor::Rich {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::Code { edit, .. } => Some(history::FocusAnchor::Code {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::Frontmatter { edit, .. } => Some(history::FocusAnchor::Frontmatter {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::MathBlock { edit, .. } => Some(history::FocusAnchor::MathBlock {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::FootnoteDef { edit, .. } => Some(history::FocusAnchor::FootnoteDef {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::Table { table, .. } => {
                    let (r, c) = table.active_cell;
                    let caret = table.cell(r, c).map_or(0, |e| e.focus.min(e.text.len()));
                    Some(history::FocusAnchor::Table {
                        block_id: fid,
                        cell: (r, c),
                        caret,
                    })
                }
                EditorBlock::Rule { .. }
                | EditorBlock::Toc { .. }
                | EditorBlock::Html { .. }
                | EditorBlock::Image { .. } => None,
            })
            .flatten()
    }

    pub(crate) fn ensure_edit_snapshot(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
    ) {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        let blocks = &self.blocks;
        let focused_block = self.focused_block;
        let pending = &mut self.pending_edit_snapshot;
        blocks.with_block(idx, focused_block, |block| match (block, table_cell) {
            (EditorBlock::Rich { kind, edit, .. }, None) => {
                let caret = edit.focus.min(edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target: PendingEditTarget::Rich { caret: c, .. },
                }) = pending
                    && *snap_id == block_id
                {
                    *c = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::Rich {
                        kind: *kind,
                        text: edit.text.clone(),
                        marks: edit.marks().to_vec(),
                        caret,
                    },
                });
            }
            (EditorBlock::Code { edit, .. }, None) => {
                let caret = edit.focus.min(edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target: PendingEditTarget::Code { caret: c, .. },
                }) = pending
                    && *snap_id == block_id
                {
                    *c = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::Code {
                        text: edit.text.clone(),
                        caret,
                    },
                });
            }
            (EditorBlock::Frontmatter { edit, .. }, None) => {
                let caret = edit.focus.min(edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target: PendingEditTarget::Frontmatter { caret: c, .. },
                }) = pending
                    && *snap_id == block_id
                {
                    *c = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::Frontmatter {
                        text: edit.text.clone(),
                        caret,
                    },
                });
            }
            (EditorBlock::MathBlock { edit, .. }, None) => {
                let caret = edit.focus.min(edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target: PendingEditTarget::MathBlock { caret: c, .. },
                }) = pending
                    && *snap_id == block_id
                {
                    *c = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::MathBlock {
                        text: edit.text.clone(),
                        caret,
                    },
                });
            }
            (EditorBlock::FootnoteDef { edit, .. }, None) => {
                let caret = edit.focus.min(edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target: PendingEditTarget::FootnoteDef { caret: c, .. },
                }) = pending
                    && *snap_id == block_id
                {
                    *c = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::FootnoteDef {
                        text: edit.text.clone(),
                        marks: edit.marks().to_vec(),
                        caret,
                    },
                });
            }
            (EditorBlock::Table { table, .. }, Some((r, c))) => {
                let Some(cell_edit) = table.cell(r, c) else {
                    return;
                };
                let caret = cell_edit.focus.min(cell_edit.text.len());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target:
                        PendingEditTarget::TableCell {
                            cell: prev_cell,
                            caret: prev_caret,
                            ..
                        },
                }) = pending
                    && *snap_id == block_id
                    && *prev_cell == (r, c)
                {
                    *prev_caret = caret;
                    return;
                }
                *pending = Some(PendingEditSnapshot {
                    block_id,
                    target: PendingEditTarget::TableCell {
                        cell: (r, c),
                        edit: Box::new(cell_edit.clone()),
                        caret,
                    },
                });
            }
            _ => {}
        });
    }

    pub(crate) fn commit_edit_snapshot(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
        coalesce: bool,
    ) {
        let before_rev = self.edit_rev.saturating_sub(1);
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            reset_pending_edit_snapshot(&mut self.pending_edit_snapshot, None);
            return;
        };
        let blocks = &self.blocks;
        let focused_block = self.focused_block;
        let ctx = EditCommitContext {
            index: idx,
            block_id,
            before_rev,
            after_rev: self.edit_rev,
            coalesce,
        };
        let pending = &mut self.pending_edit_snapshot;
        let history = &mut self.history;
        let found = blocks.with_block(idx, focused_block, |block| match (block, table_cell) {
            (EditorBlock::Rich { kind, edit, .. }, None) => {
                let (after_caret, after_focus) = clamped_caret_and_focus(edit, |caret| {
                    RichEditBlockKind::Rich.focus_anchor(block_id, caret)
                });
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target:
                        PendingEditTarget::Rich {
                            kind: before_kind,
                            text: before_text,
                            marks: before_marks,
                            caret: before_caret,
                        },
                }) = pending
                    && *snap_id == block_id
                {
                    if *before_kind == *kind {
                        commit_rich_text_edit(
                            ctx,
                            RichEditBlockKind::Rich,
                            edit,
                            RichEditSnapshotState {
                                text: before_text,
                                marks: before_marks,
                                caret: before_caret,
                            },
                            after_caret,
                            history,
                        );
                    } else {
                        let prev_kind = *before_kind;
                        let prev_caret = *before_caret;
                        let prev_text = std::mem::replace(before_text, edit.text.clone());
                        let prev_marks = std::mem::replace(before_marks, edit.marks().to_vec());
                        *before_kind = *kind;
                        *before_caret = after_caret;
                        let before_block = EditorBlock::Rich {
                            id: block_id,
                            kind: prev_kind,
                            edit: new_rich_edit(prev_text, prev_marks),
                        };
                        let after_block = EditorBlock::Rich {
                            id: block_id,
                            kind: *kind,
                            edit: edit.clone(),
                        };
                        history.push(history::HistoryEntry {
                            before_rev: ctx.before_rev,
                            after_rev: ctx.after_rev,
                            op: history::HistoryOp::SpliceBlocks {
                                index: idx,
                                before: vec![BlockSlotSnapshot::Edited(before_block)],
                                after: vec![BlockSlotSnapshot::Edited(after_block)],
                            },
                            before_focus: Some(
                                RichEditBlockKind::Rich.focus_anchor(block_id, prev_caret),
                            ),
                            after_focus,
                            coalesce_key: None,
                            timestamp_ms: now_ms(),
                        });
                    }
                } else {
                    reset_pending_edit_snapshot(
                        pending,
                        Some((
                            block_id,
                            PendingEditTarget::Rich {
                                kind: *kind,
                                text: edit.text.clone(),
                                marks: edit.marks().to_vec(),
                                caret: after_caret,
                            },
                        )),
                    );
                }
            }
            (EditorBlock::Code { edit, .. }, None) => {
                commit_plain_block_edit(ctx, PlainEditBlockKind::Code, edit, pending, history);
            }
            (EditorBlock::Frontmatter { edit, .. }, None) => {
                commit_plain_block_edit(
                    ctx,
                    PlainEditBlockKind::Frontmatter,
                    edit,
                    pending,
                    history,
                );
            }
            (EditorBlock::MathBlock { edit, .. }, None) => {
                commit_plain_block_edit(ctx, PlainEditBlockKind::MathBlock, edit, pending, history);
            }
            (EditorBlock::FootnoteDef { edit, .. }, None) => {
                let (after_caret, _) = clamped_caret_and_focus(edit, |caret| {
                    RichEditBlockKind::FootnoteDef.focus_anchor(block_id, caret)
                });
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target:
                        PendingEditTarget::FootnoteDef {
                            text: before_text,
                            marks: before_marks,
                            caret: before_caret,
                        },
                }) = pending
                    && *snap_id == block_id
                {
                    commit_rich_text_edit(
                        ctx,
                        RichEditBlockKind::FootnoteDef,
                        edit,
                        RichEditSnapshotState {
                            text: before_text,
                            marks: before_marks,
                            caret: before_caret,
                        },
                        after_caret,
                        history,
                    );
                } else {
                    reset_pending_edit_snapshot(
                        pending,
                        Some((
                            block_id,
                            PendingEditTarget::FootnoteDef {
                                text: edit.text.clone(),
                                marks: edit.marks().to_vec(),
                                caret: after_caret,
                            },
                        )),
                    );
                }
            }
            (EditorBlock::Table { table, .. }, Some((r, c))) => {
                let Some(cell_edit) = table.cell(r, c) else {
                    reset_pending_edit_snapshot(pending, None);
                    return;
                };
                let (after_caret, after_focus) =
                    clamped_caret_and_focus(cell_edit, |caret| history::FocusAnchor::Table {
                        block_id,
                        cell: (r, c),
                        caret,
                    });
                let after_cell = Box::new(cell_edit.clone());
                if let Some(PendingEditSnapshot {
                    block_id: snap_id,
                    target:
                        PendingEditTarget::TableCell {
                            cell: prev_cell,
                            edit: before_cell,
                            caret: before_caret,
                        },
                }) = pending
                    && *snap_id == block_id
                    && *prev_cell == (r, c)
                {
                    let prev_edit = std::mem::replace(before_cell, after_cell.clone());
                    let prev_caret = *before_caret;
                    *before_caret = after_caret;
                    history.push(history::HistoryEntry {
                        before_rev: ctx.before_rev,
                        after_rev: ctx.after_rev,
                        op: history::HistoryOp::TableCell {
                            index: idx,
                            block_id,
                            cell: (r, c),
                            before: prev_edit,
                            after: after_cell,
                        },
                        before_focus: Some(history::FocusAnchor::Table {
                            block_id,
                            cell: (r, c),
                            caret: prev_caret,
                        }),
                        after_focus,
                        coalesce_key: coalesce.then_some(block_id),
                        timestamp_ms: now_ms(),
                    });
                } else {
                    reset_pending_edit_snapshot(
                        pending,
                        Some((
                            block_id,
                            PendingEditTarget::TableCell {
                                cell: (r, c),
                                edit: after_cell,
                                caret: after_caret,
                            },
                        )),
                    );
                }
            }
            _ => {
                reset_pending_edit_snapshot(pending, None);
            }
        });
        if found.is_none() {
            reset_pending_edit_snapshot(&mut self.pending_edit_snapshot, None);
        }
    }

    pub(crate) fn begin_table_structural_history(
        &self,
        block_id: u64,
    ) -> Option<(usize, u64, Option<history::FocusAnchor>, u64)> {
        let index = self.blocks.position_by_id(block_id)?;
        Some((index, block_id, self.current_focus_anchor(), self.edit_rev))
    }

    pub(crate) fn record_table_structural_history(
        &mut self,
        token: Option<(usize, u64, Option<history::FocusAnchor>, u64)>,
        make_op: impl FnOnce(usize, u64) -> history::HistoryOp,
    ) {
        let Some((index, block_id, before_focus, before_rev)) = token else {
            return;
        };
        if self.edit_rev == before_rev {
            return;
        }
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: make_op(index, block_id),
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: None,
            timestamp_ms: now_ms(),
        });
    }

    pub(crate) fn snapshot_block_for_history(
        &self,
        block_id: u64,
    ) -> Option<(usize, EditorBlock, Option<history::FocusAnchor>, u64)> {
        let idx = self.blocks.position_by_id(block_id)?;
        let before = self.blocks.snapshot_block(idx)?;
        Some((idx, before, self.current_focus_anchor(), self.edit_rev))
    }

    pub(crate) fn record_block_history(
        &mut self,
        snap: Option<(usize, EditorBlock, Option<history::FocusAnchor>, u64)>,
        coalesce: bool,
    ) {
        let Some((idx, before, before_focus, before_rev)) = snap else {
            return;
        };
        if self.edit_rev == before_rev {
            return;
        }
        let Some(after) = self.blocks.snapshot_block(idx) else {
            self.pending_edit_snapshot = None;
            return;
        };
        let block_id = after.id();
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::SpliceBlocks {
                index: idx,
                before: vec![BlockSlotSnapshot::Edited(before)],
                after: vec![BlockSlotSnapshot::Edited(after)],
            },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: coalesce.then_some(block_id),
            timestamp_ms: now_ms(),
        });
    }

    pub(crate) fn begin_splice_history(
        &self,
        start: usize,
        end_exclusive: usize,
    ) -> (
        usize,
        Vec<BlockSlotSnapshot>,
        Option<history::FocusAnchor>,
        u64,
    ) {
        let before = self.blocks.snapshot_slot_range(start..end_exclusive);
        (start, before, self.current_focus_anchor(), self.edit_rev)
    }

    pub(crate) fn finish_splice_history(
        &mut self,
        token: (
            usize,
            Vec<BlockSlotSnapshot>,
            Option<history::FocusAnchor>,
            u64,
        ),
        after_end: usize,
    ) {
        let (index, before, before_focus, before_rev) = token;
        if self.edit_rev == before_rev {
            return;
        }
        let after = self.blocks.snapshot_slot_range(index..after_end);
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::SpliceBlocks {
                index,
                before,
                after,
            },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: None,
            timestamp_ms: now_ms(),
        });
    }

    pub(crate) fn ensure_source_snapshot(&mut self) {
        self.invalidate_source_line_starts();
        let len = self.edit.text.len();
        let anchor = self.edit.anchor.min(len);
        let caret = self.edit.focus.min(len);
        let sel_start = self
            .edit
            .text
            .floor_char_boundary(self.edit.anchor.min(self.edit.focus));
        let sel_end = self
            .edit
            .text
            .ceil_char_boundary(self.edit.anchor.max(self.edit.focus));
        match &mut self.pending_source_snapshot {
            Some(prev) if prev.rev == self.edit_rev => {
                let text_unchanged = prev.before_len == len
                    && self
                        .edit
                        .text
                        .get(prev.window_start..prev.window_start + prev.window.len())
                        == Some(prev.window.as_str());
                if !text_unchanged {
                    // Text was already mutated in-place before `commit_source_snapshot` ran
                    // (for example, Rune invoking `on_edit` again before `on_input_change`).
                    // Keep the original pre-edit snapshot intact so the diff is not lost.
                } else if prev.contains_selection_with_margin(sel_start, sel_end) {
                    prev.anchor = anchor;
                    prev.caret = caret;
                } else {
                    *prev = SourceSnapshot::capture(
                        &self.edit.text,
                        self.edit.anchor,
                        self.edit.focus,
                        self.edit_rev,
                    );
                }
            }
            slot => {
                *slot = Some(SourceSnapshot::capture(
                    &self.edit.text,
                    self.edit.anchor,
                    self.edit.focus,
                    self.edit_rev,
                ));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn commit_source_snapshot(&mut self) {
        self.commit_source_snapshot_with_coalesce(true);
    }

    pub(crate) fn commit_source_snapshot_with_tx(&mut self, tx: &mut Tx) {
        self.commit_source_snapshot_with_coalesce_and_tx(true, tx);
    }

    pub(crate) fn commit_source_snapshot_with_coalesce_and_tx(
        &mut self,
        coalesce: bool,
        tx: &mut Tx,
    ) {
        self.commit_source_snapshot_with_coalesce(coalesce);
        self.schedule_source_metadata_debounce(tx);
        self.schedule_split_preview_sync(Some(tx));
    }

    pub(crate) fn commit_source_snapshot_with_coalesce(&mut self, coalesce: bool) {
        let before_rev = self.edit_rev;
        let prev = self.pending_source_snapshot.take();
        self.mark_source_modified_without_find_sync();
        let after_anchor = self.edit.anchor.min(self.edit.text.len());
        let after_caret = self.edit.focus.min(self.edit.text.len());
        let Some(prev) = prev else {
            self.sync_find_matches();
            return;
        };
        if prev.rev != before_rev {
            self.sync_find_matches();
            return;
        }
        let before_window_end = prev.window_start + prev.window.len();
        let before_suffix_len = prev.before_len.saturating_sub(before_window_end);
        let after_len = self.edit.text.len();
        let Some(after_window_end) = after_len.checked_sub(before_suffix_len) else {
            self.sync_find_matches();
            return;
        };
        if after_window_end < prev.window_start
            || !self.edit.text.is_char_boundary(prev.window_start)
            || !self.edit.text.is_char_boundary(after_window_end)
        {
            self.sync_find_matches();
            return;
        }
        let after_window = &self.edit.text[prev.window_start..after_window_end];
        if after_window.len() < prev.prefix_guard_len + prev.suffix_guard_len {
            self.sync_find_matches();
            return;
        }
        let before_bytes = prev.window.as_bytes();
        let after_bytes = after_window.as_bytes();
        if prev.prefix_guard_len > 0
            && after_bytes[..prev.prefix_guard_len] != before_bytes[..prev.prefix_guard_len]
        {
            self.sync_find_matches();
            return;
        }
        if prev.suffix_guard_len > 0
            && after_bytes[after_bytes.len() - prev.suffix_guard_len..]
                != before_bytes[before_bytes.len() - prev.suffix_guard_len..]
        {
            self.sync_find_matches();
            return;
        }
        let (local_start, removed, inserted) =
            history::diff_source_text(&prev.window, after_window);
        let start = prev.window_start + local_start;
        let old_len = removed.len();
        let new_len = inserted.len();
        if !removed.is_empty() || !inserted.is_empty() {
            self.history.push(history::HistoryEntry {
                before_rev,
                after_rev: self.edit_rev,
                op: history::HistoryOp::SourceText {
                    start,
                    removed,
                    inserted,
                },
                before_focus: Some(history::FocusAnchor::Source {
                    anchor: prev.anchor,
                    caret: prev.caret,
                }),
                after_focus: Some(history::FocusAnchor::Source {
                    anchor: after_anchor,
                    caret: after_caret,
                }),
                coalesce_key: coalesce.then_some(u64::MAX),
                timestamp_ms: now_ms(),
            });
        }
        self.sync_find_matches_for_source_delta(start, old_len, new_len);
    }

    pub(crate) fn record_source_delta(
        &mut self,
        start: usize,
        removed: String,
        inserted: String,
        before_caret: usize,
        after_caret: usize,
        coalesce: bool,
    ) {
        let before_rev = self.edit_rev;
        self.pending_source_snapshot = None;
        self.mark_source_modified_without_find_sync();
        let old_len = removed.len();
        let new_len = inserted.len();
        if removed != inserted {
            self.history.push(history::HistoryEntry {
                before_rev,
                after_rev: self.edit_rev,
                op: history::HistoryOp::SourceText {
                    start,
                    removed,
                    inserted,
                },
                before_focus: Some(history::FocusAnchor::Source {
                    anchor: before_caret,
                    caret: before_caret,
                }),
                after_focus: Some(history::FocusAnchor::Source {
                    anchor: after_caret,
                    caret: after_caret,
                }),
                coalesce_key: coalesce.then_some(u64::MAX),
                timestamp_ms: now_ms(),
            });
        }
        self.sync_find_matches_for_source_delta(start, old_len, new_len);
    }

    pub(crate) fn replace_source_range(
        &mut self,
        range: std::ops::Range<usize>,
        replacement: &str,
        coalesce: bool,
    ) -> bool {
        if range.start > range.end
            || range.end > self.edit.text.len()
            || !self.edit.text.is_char_boundary(range.start)
            || !self.edit.text.is_char_boundary(range.end)
        {
            return false;
        }
        let before_caret = self.edit.focus.min(self.edit.text.len());
        let removed = self.edit.text[range.start..range.end].to_owned();
        self.edit.set_selection(range.start, range.end);
        self.edit.insert(replacement);
        let after_caret = self.edit.focus.min(self.edit.text.len());
        self.record_source_delta(
            range.start,
            removed,
            replacement.to_owned(),
            before_caret,
            after_caret,
            coalesce,
        );
        true
    }

    pub(crate) fn insert_source_text(&mut self, text: &str, coalesce: bool) {
        let start = self
            .edit
            .text
            .floor_char_boundary(self.edit.anchor.min(self.edit.focus));
        let end = self
            .edit
            .text
            .ceil_char_boundary(self.edit.anchor.max(self.edit.focus));
        let _ = self.replace_source_range(start..end, text, coalesce);
    }

    #[cfg(test)]
    pub(crate) fn pending_source_snapshot_heap_bytes(&self) -> usize {
        self.pending_source_snapshot
            .as_ref()
            .map_or(0, |snap| snap.window.capacity())
    }

    fn apply_focus_anchor_state(&mut self, anchor: Option<history::FocusAnchor>) -> Option<String> {
        self.clear_editor_focus();
        match anchor {
            Some(history::FocusAnchor::Rich { block_id, caret }) => {
                if self.blocks.contains_id(block_id) {
                    self.focus_rich_block(block_id, Some(caret));
                    self.bump_block_rev(block_id);
                    Some(format!("rich-block-{block_id}"))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::Code { block_id, caret }) => {
                if let Some(EditorBlock::Code { edit, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    let clamped = edit.text.floor_char_boundary(caret);
                    edit.set_caret(clamped);
                    edit.focused = true;
                    self.focused_block = Some(block_id);
                    self.active_code_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    Some(format!("code-editor-{block_id}/input"))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::Frontmatter { block_id, caret }) => {
                if let Some(EditorBlock::Frontmatter { edit, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    let clamped = edit.text.floor_char_boundary(caret);
                    edit.set_caret(clamped);
                    edit.focused = true;
                    self.collapsed_frontmatter.retain(|id| *id != block_id);
                    self.focused_block = Some(block_id);
                    self.active_frontmatter_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    Some(format!("frontmatter-editor-{block_id}/input"))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::MathBlock { block_id, caret }) => {
                if let Some(EditorBlock::MathBlock { edit, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    let clamped = edit.text.floor_char_boundary(caret);
                    edit.set_caret(clamped);
                    edit.focused = true;
                    self.focused_block = Some(block_id);
                    self.active_math_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    Some(format!("math-editor-{block_id}/input"))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::FootnoteDef { block_id, caret }) => {
                if let Some(EditorBlock::FootnoteDef { edit, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    let clamped = edit.text.floor_char_boundary(caret);
                    edit.set_caret(clamped);
                    edit.focused = true;
                    self.focused_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    Some(format!("footnote-block-{block_id}"))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::Table {
                block_id,
                cell: (r, c),
                caret,
            }) => {
                if let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    table.focus_cell_at(block_id, r, c, caret);
                    self.focused_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    Some(table::cell_key(block_id, r, c))
                } else {
                    None
                }
            }
            Some(history::FocusAnchor::Source { anchor, caret }) => {
                let clamped_anchor = self.edit.text.floor_char_boundary(anchor);
                let clamped_caret = self.edit.text.floor_char_boundary(caret);
                self.edit.set_selection(clamped_anchor, clamped_caret);
                self.edit.focused = true;
                Some("source-editor".to_owned())
            }
            None => None,
        }
    }

    pub(crate) fn restore_focus_anchor(
        &mut self,
        anchor: Option<history::FocusAnchor>,
        tx: &mut Tx,
    ) {
        if let Some(focus_key) = self.apply_focus_anchor_state(anchor) {
            tx.focus(focus_key, false);
        } else {
            tx.blur();
        }
    }

    fn blocks_structurally_equivalent(a: &EditorBlock, b: &EditorBlock) -> bool {
        a.kind_tag() == b.kind_tag()
    }

    fn try_replace_single_block_in_place(
        blocks: &mut BlockStore,
        expanded_code: &[u64],
        idx: usize,
        current: &EditorBlock,
        target: &EditorBlock,
        scale: f32,
    ) -> Option<(u64, bool)> {
        let block_id = target.id();
        if current.id() != block_id
            || !Self::blocks_structurally_equivalent(current, target)
            || blocks.id_at(idx) != Some(block_id)
        {
            return None;
        }
        let expanded = expanded_code.contains(&block_id);
        let prev_h = blocks.estimate_slot_height(idx, expanded, scale);
        blocks.replace_block(idx, target.clone())?;
        let new_h = blocks.estimate_slot_height(idx, expanded, scale);
        Some((block_id, new_h != prev_h))
    }

    fn apply_text_delta_to_edit(
        edit: &mut TextEdit,
        start: usize,
        remove_len: usize,
        insert: &str,
        marks: Option<&[MarkRange]>,
    ) -> bool {
        let end = start.saturating_add(remove_len);
        if end > edit.text.len()
            || !edit.text.is_char_boundary(start)
            || !edit.text.is_char_boundary(end)
        {
            return false;
        }
        edit.text.replace_range(start..end, insert);
        let clamped = edit.text.floor_char_boundary(edit.focus);
        edit.set_caret(clamped);
        if let Some(m) = marks {
            edit.set_marks(m.to_vec());
        }
        edit.sync_invariants();
        true
    }

    fn try_edit_block_in_place(
        blocks: &mut BlockStore,
        expanded_code: &[u64],
        index: usize,
        block_id: u64,
        scale: f32,
        edit_block: impl FnOnce(&mut EditorBlock) -> bool,
    ) -> Option<(u64, bool)> {
        if blocks.id_at(index) != Some(block_id) {
            return None;
        }
        let expanded = expanded_code.contains(&block_id);
        let prev_h = blocks.estimate_slot_height(index, expanded, scale);
        let block = blocks.materialize_mut(index)?;
        if block.id() != block_id || !edit_block(block) {
            return None;
        }
        blocks.mark_touched();
        let new_h = blocks.estimate_slot_height(index, expanded, scale);
        Some((block_id, new_h != prev_h))
    }

    pub(crate) fn apply_undo(&mut self, tx: &mut Tx) -> bool {
        self.apply_history(HistoryDirection::Undo, tx)
    }

    pub(crate) fn apply_redo(&mut self, tx: &mut Tx) -> bool {
        self.apply_history(HistoryDirection::Redo, tx)
    }

    fn apply_mode_switch_history(&mut self, entry: &history::HistoryEntry, dir: HistoryDirection) {
        let history::HistoryOp::ModeSwitch {
            from_mode,
            to_mode,
            diff,
            preview_block_ids,
        } = &entry.op
        else {
            return;
        };
        let target_mode = match dir {
            HistoryDirection::Undo => *from_mode,
            HistoryDirection::Redo => *to_mode,
        };
        if self.mode == target_mode {
            return;
        }
        let markdown = match self.mode {
            DocumentMode::Source | DocumentMode::Split => std::mem::take(&mut self.edit.text),
            DocumentMode::Preview => match diff {
                history::ModeSwitchDiff::Deferred(raw_source) => raw_source.as_ref().to_owned(),
                history::ModeSwitchDiff::None | history::ModeSwitchDiff::Touched => {
                    self.blocks.to_markdown()
                }
            },
        };
        self.selection = None;
        self.selection_drag = None;
        self.clear_editor_focus();
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
        self.cached_source_snapshot = None;
        self.cached_preview_snapshot = None;
        self.split_preview_dirty = false;
        self.split_preview_debounce_at = None;
        self.split_preview_in_flight = None;
        self.split_scroll_lock = None;
        self.invalidate_source_line_starts();
        match target_mode {
            DocumentMode::Source => {
                self.source_metadata_debounce_at = None;
                self.cached_block_text_stats.clear();
                self.edit = TextEdit::new(markdown);
                self.blocks.clear();
                self.mode = DocumentMode::Source;
                self.update_source_metadata_or_mark_dirty();
            }
            DocumentMode::Preview => {
                self.edit = TextEdit::new("");
                self.blocks = BlockStore::from_markdown(markdown, &mut self.next_block_id);
                if self.blocks.restore_block_ids(preview_block_ids) {
                    let max_id = preview_block_ids.iter().copied().max().unwrap_or(0);
                    self.next_block_id = self.next_block_id.max(max_id.saturating_add(1));
                }
                self.mode = DocumentMode::Preview;
                self.clear_layout_caches();
                self.refresh_block_metadata();
            }
            DocumentMode::Split => {
                self.source_metadata_debounce_at = None;
                self.blocks = BlockStore::from_markdown(markdown.clone(), &mut self.next_block_id);
                if self.blocks.restore_block_ids(preview_block_ids) {
                    let max_id = preview_block_ids.iter().copied().max().unwrap_or(0);
                    self.next_block_id = self.next_block_id.max(max_id.saturating_add(1));
                }
                self.edit = TextEdit::new(markdown);
                self.mode = DocumentMode::Split;
                self.clear_layout_caches();
                self.refresh_block_metadata();
                self.refresh_split_heading_offsets();
            }
        }
    }

    fn scroll_to_focus_anchor(&self, anchor: Option<history::FocusAnchor>, tx: &mut Tx) {
        match anchor {
            Some(history::FocusAnchor::Source { caret, .. }) => {
                self.scroll_source_to_offset(caret, tx);
            }
            Some(
                history::FocusAnchor::Rich { block_id, .. }
                | history::FocusAnchor::Code { block_id, .. }
                | history::FocusAnchor::Frontmatter { block_id, .. }
                | history::FocusAnchor::MathBlock { block_id, .. }
                | history::FocusAnchor::FootnoteDef { block_id, .. }
                | history::FocusAnchor::Table { block_id, .. },
            ) => {
                if let Some(idx) = self.blocks.position_by_id(block_id)
                    && let Some(row_key) = self.cached_row_keys.get(idx).cloned()
                {
                    tx.scroll_key_to(row_key, 48.0);
                }
            }
            None => {}
        }
    }

    fn apply_history(&mut self, dir: HistoryDirection, tx: &mut Tx) -> bool {
        self.commit_image_editor();
        let has_target = match dir {
            HistoryDirection::Undo => self.history.has_undo(),
            HistoryDirection::Redo => self.history.has_redo(),
        };
        if !has_target {
            return false;
        }
        let mut crossed_mode_boundary = false;
        while let Some(ms_entry) = match dir {
            HistoryDirection::Undo => self.history.pop_undo_if_mode_switch(),
            HistoryDirection::Redo => self.history.pop_redo_if_mode_switch(),
        } {
            self.apply_mode_switch_history(&ms_entry, dir);
            crossed_mode_boundary = true;
        }
        let entry = match dir {
            HistoryDirection::Undo => self.history.pop_undo(),
            HistoryDirection::Redo => self.history.pop_redo(),
        };
        let Some(entry) = entry else {
            return false;
        };
        let (target_rev, target_focus) = match dir {
            HistoryDirection::Undo => (entry.before_rev, entry.before_focus),
            HistoryDirection::Redo => (entry.after_rev, entry.after_focus),
        };
        let mut bumped_block_ids = Vec::new();
        let mut fast_path_block: Option<(u64, bool)> = None;
        let mut fast_path_blocks: Option<Vec<usize>> = None;
        let mut fast_path_source_delta: Option<(usize, usize, usize)> = None;
        match (self.mode, &entry.op) {
            (
                DocumentMode::Preview,
                history::HistoryOp::SpliceBlocks {
                    index,
                    before,
                    after,
                },
            ) => {
                let (current_slice, target_slice) = match dir {
                    HistoryDirection::Undo => (after, before),
                    HistoryDirection::Redo => (before, after),
                };
                if let (
                    [BlockSlotSnapshot::Edited(current_block)],
                    [BlockSlotSnapshot::Edited(target_block)],
                ) = (current_slice.as_slice(), target_slice.as_slice())
                    && let Some((block_id, height_changed)) =
                        Self::try_replace_single_block_in_place(
                            &mut self.blocks,
                            &self.expanded_code,
                            *index,
                            current_block,
                            target_block,
                            self.cached_text_scale,
                        )
                {
                    bumped_block_ids.push(block_id);
                    fast_path_block = Some((block_id, height_changed));
                } else {
                    self.blocks
                        .splice_slots(*index, current_slice.len(), target_slice.clone());
                }
            }
            (DocumentMode::Preview, history::HistoryOp::PatchBlocks { patches }) => {
                let replaced_in_place =
                    if let [(idx, before_block, after_block)] = patches.as_slice() {
                        let (current_block, target_block) = match dir {
                            HistoryDirection::Undo => (after_block, before_block),
                            HistoryDirection::Redo => (before_block, after_block),
                        };
                        Self::try_replace_single_block_in_place(
                            &mut self.blocks,
                            &self.expanded_code,
                            *idx,
                            current_block,
                            target_block,
                            self.cached_text_scale,
                        )
                    } else {
                        None
                    };
                if let Some((block_id, height_changed)) = replaced_in_place {
                    bumped_block_ids.push(block_id);
                    fast_path_block = Some((block_id, height_changed));
                } else {
                    let mut patched_indices = Vec::with_capacity(patches.len());
                    for (idx, before, after) in patches {
                        let target = match dir {
                            HistoryDirection::Undo => before,
                            HistoryDirection::Redo => after,
                        };
                        let bid = target.id();
                        self.blocks.replace_block(*idx, target.clone());
                        bumped_block_ids.push(bid);
                        patched_indices.push(*idx);
                    }
                    fast_path_blocks = Some(patched_indices);
                }
            }
            (DocumentMode::Preview, history::HistoryOp::MoveBlock { from, to }) => {
                let (src, dst) = match dir {
                    HistoryDirection::Undo => (*to, *from),
                    HistoryDirection::Redo => (*from, *to),
                };
                self.blocks.move_block(src, dst);
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableCell {
                    index,
                    block_id,
                    cell: (r, c),
                    before,
                    after,
                },
            ) => {
                let target_cell = match dir {
                    HistoryDirection::Undo => before,
                    HistoryDirection::Redo => after,
                };
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        let Some(cell_edit) = table.cell_mut(*r, *c) else {
                            return false;
                        };
                        *cell_edit = (**target_cell).clone();
                        table.mark_cell_dirty(*r, *c);
                        true
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableInsertRow {
                    index,
                    block_id,
                    row_idx,
                    row_id,
                },
            ) => {
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        match dir {
                            HistoryDirection::Undo => table.delete_row_at(*row_idx).is_some(),
                            HistoryDirection::Redo => table.insert_blank_row_at(*row_idx, *row_id),
                        }
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableDeleteRow {
                    index,
                    block_id,
                    row_idx,
                    row_id,
                    cells,
                },
            ) => {
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        match dir {
                            HistoryDirection::Undo => {
                                table.insert_row_at(*row_idx, cells.clone(), *row_id, true)
                            }
                            HistoryDirection::Redo => table.delete_row_at(*row_idx).is_some(),
                        }
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableInsertCol {
                    index,
                    block_id,
                    col_idx,
                    align,
                    header,
                },
            ) => {
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        match dir {
                            HistoryDirection::Undo => table.delete_col_at(*col_idx).is_some(),
                            HistoryDirection::Redo => {
                                table.insert_blank_col_at(*col_idx, *align, (**header).clone())
                            }
                        }
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableDeleteCol {
                    index,
                    block_id,
                    col_idx,
                    align,
                    header,
                    cells,
                },
            ) => {
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        match dir {
                            HistoryDirection::Undo => table.insert_col_at(
                                *col_idx,
                                *align,
                                (**header).clone(),
                                cells.clone(),
                                true,
                            ),
                            HistoryDirection::Redo => table.delete_col_at(*col_idx).is_some(),
                        }
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::TableSetColAlign {
                    index,
                    block_id,
                    col_idx,
                    before,
                    after,
                },
            ) => {
                let target_align = match dir {
                    HistoryDirection::Undo => *before,
                    HistoryDirection::Redo => *after,
                };
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let EditorBlock::Table { table, .. } = block else {
                            return false;
                        };
                        table.set_col_align(*col_idx, target_align).is_some()
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::CodeText {
                    index,
                    block_id,
                    start,
                    removed,
                    inserted,
                },
            ) => {
                let (remove_len, insert) = match dir {
                    HistoryDirection::Undo => (inserted.len(), removed.as_str()),
                    HistoryDirection::Redo => (removed.len(), inserted.as_str()),
                };
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let (EditorBlock::Code { edit, .. }
                        | EditorBlock::Frontmatter { edit, .. }
                        | EditorBlock::MathBlock { edit, .. }) = block
                        else {
                            return false;
                        };
                        Self::apply_text_delta_to_edit(edit, *start, remove_len, insert, None)
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Preview,
                history::HistoryOp::RichText {
                    index,
                    block_id,
                    start,
                    removed,
                    inserted,
                    marks,
                },
            ) => {
                let (remove_len, insert, target_marks) = match dir {
                    HistoryDirection::Undo => (
                        inserted.len(),
                        removed.as_str(),
                        marks
                            .as_ref()
                            .map(|(before_marks, _)| before_marks.as_slice()),
                    ),
                    HistoryDirection::Redo => (
                        removed.len(),
                        inserted.as_str(),
                        marks
                            .as_ref()
                            .map(|(_, after_marks)| after_marks.as_slice()),
                    ),
                };
                let Some((bid, height_changed)) = Self::try_edit_block_in_place(
                    &mut self.blocks,
                    &self.expanded_code,
                    *index,
                    *block_id,
                    self.cached_text_scale,
                    |block| {
                        let (EditorBlock::Rich { edit, .. }
                        | EditorBlock::FootnoteDef { edit, .. }) = block
                        else {
                            return false;
                        };
                        Self::apply_text_delta_to_edit(
                            edit,
                            *start,
                            remove_len,
                            insert,
                            target_marks,
                        )
                    },
                ) else {
                    return false;
                };
                bumped_block_ids.push(bid);
                fast_path_block = Some((bid, height_changed));
            }
            (
                DocumentMode::Source | DocumentMode::Split,
                history::HistoryOp::SourceText {
                    start,
                    removed,
                    inserted,
                },
            ) => {
                let (remove_len, insert) = match dir {
                    HistoryDirection::Undo => (inserted.len(), removed.as_str()),
                    HistoryDirection::Redo => (removed.len(), inserted.as_str()),
                };
                let end = start.saturating_add(remove_len);
                let old_len = self.edit.text.len();
                if end > old_len
                    || !self.edit.text.is_char_boundary(*start)
                    || !self.edit.text.is_char_boundary(end)
                {
                    return false;
                }
                self.edit.text.replace_range(*start..end, insert);
                *self.cached_source_line_starts.borrow_mut() = None;
                let clamped = self.edit.text.floor_char_boundary(self.edit.focus);
                self.edit.set_caret(clamped);
                fast_path_source_delta = Some((*start, remove_len, insert.len()));
            }
            _ => return false,
        }
        for bid in bumped_block_ids {
            self.bump_block_rev(bid);
        }
        self.selection = None;
        self.selection_drag = None;
        self.copied_block = None;
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
        self.edit_rev = target_rev;
        if self.mode == DocumentMode::Preview {
            if let Some((block_id, height_changed)) = fast_path_block {
                if height_changed {
                    self.clear_layout_caches();
                } else {
                    self.evict_block_layout_cache(block_id);
                }
                self.refresh_single_block_metadata(block_id);
            } else {
                self.clear_layout_caches();
                self.refresh_block_metadata();
            }
        } else if self.mode == DocumentMode::Split {
            self.source_metadata_debounce_at = None;
            self.schedule_split_preview_sync(Some(tx));
        } else {
            self.update_source_metadata_or_mark_dirty();
            self.schedule_source_metadata_debounce(tx);
        }
        self.restore_focus_anchor(target_focus, tx);
        if crossed_mode_boundary {
            self.scroll_to_focus_anchor(target_focus, tx);
        }
        self.refresh_dirty_after_edit();
        if crossed_mode_boundary {
            self.sync_find_matches();
        } else if let Some((block_id, _)) = fast_path_block {
            self.sync_find_matches_for_block(block_id);
        } else if let Some(block_indices) = fast_path_blocks {
            self.sync_find_matches_for_blocks(&block_indices);
        } else if let Some((start, old_len, new_len)) = fast_path_source_delta {
            self.sync_find_matches_for_source_delta(start, old_len, new_len);
        } else {
            self.sync_find_matches();
        }
        true
    }

    pub(crate) fn switch_to_source(&mut self) {
        self.switch_to_source_impl(None);
    }

    pub(crate) fn switch_to_source_with_tx(&mut self, tx: &mut Tx) {
        self.switch_to_source_impl(Some(tx));
    }

    fn switch_to_source_impl(&mut self, tx: Option<&mut Tx>) {
        if self.mode == DocumentMode::Source {
            return;
        }
        let from_mode = self.mode;
        self.commit_image_editor();
        let before_focus = self.current_focus_anchor();
        let preview_was_touched = from_mode == DocumentMode::Preview && self.blocks.is_touched();
        let record_history = self.history.has_any_entries();
        let preview_block_ids = if record_history {
            self.blocks.all_ids()
        } else {
            Vec::new()
        };
        let mapped_offset = if from_mode == DocumentMode::Split {
            let caret = self.edit.focus.min(self.edit.text.len());
            self.split_preview_dirty = false;
            self.split_preview_debounce_at = None;
            self.split_preview_in_flight = None;
            self.split_scroll_lock = None;
            self.source_metadata_debounce_at = None;
            self.cached_preview_snapshot = None;
            self.cached_block_text_stats.clear();
            self.cached_image_blocks.clear();
            self.cached_image_key_index = None;
            self.blocks.clear();
            self.mode = DocumentMode::Source;
            self.update_source_metadata_or_mark_dirty();
            if tx.is_some() {
                self.edit.focused = true;
            }
            Some(caret)
        } else {
            let target_idx = match before_focus {
                Some(
                    history::FocusAnchor::Rich { block_id, .. }
                    | history::FocusAnchor::Code { block_id, .. }
                    | history::FocusAnchor::Frontmatter { block_id, .. }
                    | history::FocusAnchor::MathBlock { block_id, .. }
                    | history::FocusAnchor::FootnoteDef { block_id, .. }
                    | history::FocusAnchor::Table { block_id, .. },
                ) => self.blocks.position_by_id(block_id),
                Some(history::FocusAnchor::Source { .. }) | None => {
                    self.preview_top_visible_block_index()
                }
            };
            let (text, mapped_offset) = self
                .blocks
                .to_markdown_with_target_offset(target_idx, before_focus);

            self.selection = None;
            self.selection_drag = None;
            self.clear_editor_focus();
            self.pending_edit_snapshot = None;
            self.pending_source_snapshot = None;
            self.cached_source_snapshot = None;
            self.source_metadata_debounce_at = None;
            self.cached_preview_snapshot = None;
            self.split_preview_dirty = false;
            self.split_preview_debounce_at = None;
            self.split_preview_in_flight = None;
            self.split_scroll_lock = None;
            self.cached_block_text_stats.clear();
            self.cached_image_blocks.clear();
            self.cached_image_key_index = None;
            self.edit = TextEdit::new(text);
            self.invalidate_source_line_starts();
            if let Some(offset) = mapped_offset {
                let clamped = self.edit.text.floor_char_boundary(offset);
                self.edit.set_caret(clamped);
                self.source_unfocused_top_rev = None;
            } else {
                self.source_unfocused_top_rev = before_focus.is_none().then_some(self.edit_rev);
            }
            if before_focus.is_some() || tx.is_some() {
                self.edit.focused = true;
            }
            self.blocks.clear();
            self.mode = DocumentMode::Source;
            self.update_source_metadata_or_mark_dirty();
            mapped_offset
        };

        if record_history {
            let after_focus = Some(history::FocusAnchor::Source {
                anchor: self.edit.anchor.min(self.edit.text.len()),
                caret: self.edit.focus.min(self.edit.text.len()),
            });
            let diff = if preview_was_touched {
                history::ModeSwitchDiff::Touched
            } else {
                history::ModeSwitchDiff::None
            };
            let rev = self.edit_rev;
            let ts = now_ms();
            self.history.record_mode_switch(
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode,
                        to_mode: DocumentMode::Source,
                        diff: diff.clone(),
                        preview_block_ids: preview_block_ids.clone(),
                    },
                    before_focus,
                    after_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode: DocumentMode::Source,
                        to_mode: from_mode,
                        diff,
                        preview_block_ids,
                    },
                    before_focus: after_focus,
                    after_focus: before_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
            );
        }

        self.refresh_dirty_after_edit();
        self.sync_find_matches();
        if let Some(tx) = tx {
            self.schedule_source_metadata_debounce(tx);
            tx.focus("source-editor", false);
            if let Some(offset) = mapped_offset {
                self.scroll_source_to_offset(offset, tx);
            }
        }
    }

    pub(crate) fn switch_to_split(&mut self) {
        self.switch_to_split_impl(None);
    }

    pub(crate) fn switch_to_split_with_tx(&mut self, tx: &mut Tx) {
        self.switch_to_split_impl(Some(tx));
    }

    fn switch_to_split_impl(&mut self, tx: Option<&mut Tx>) {
        if self.mode == DocumentMode::Split {
            return;
        }
        let from_mode = self.mode;
        self.commit_image_editor();
        let before_focus = self.current_focus_anchor();
        let preview_was_touched = from_mode == DocumentMode::Preview && self.blocks.is_touched();
        let record_history = self.history.has_any_entries();
        let mut preview_block_ids = if record_history && from_mode == DocumentMode::Preview {
            self.blocks.all_ids()
        } else {
            Vec::new()
        };

        let (mapped_offset, mapped_block_idx) = match from_mode {
            DocumentMode::Preview => {
                let target_idx = match before_focus {
                    Some(
                        history::FocusAnchor::Rich { block_id, .. }
                        | history::FocusAnchor::Code { block_id, .. }
                        | history::FocusAnchor::Frontmatter { block_id, .. }
                        | history::FocusAnchor::MathBlock { block_id, .. }
                        | history::FocusAnchor::FootnoteDef { block_id, .. }
                        | history::FocusAnchor::Table { block_id, .. },
                    ) => self.blocks.position_by_id(block_id),
                    Some(history::FocusAnchor::Source { .. }) | None => {
                        self.preview_top_visible_block_index()
                    }
                };
                let (text, offset) = self
                    .blocks
                    .to_markdown_with_target_offset(target_idx, before_focus);
                self.selection = None;
                self.selection_drag = None;
                self.clear_editor_focus();
                self.pending_edit_snapshot = None;
                self.pending_source_snapshot = None;
                self.cached_source_snapshot = None;
                self.source_metadata_debounce_at = None;
                self.cached_preview_snapshot = None;
                self.split_preview_dirty = false;
                self.split_preview_debounce_at = None;
                self.split_preview_in_flight = None;
                self.split_scroll_lock = None;
                self.source_scroll_origin_y = None;
                self.edit = TextEdit::new(text);
                self.invalidate_source_line_starts();
                if let Some(off) = offset {
                    let clamped = self.edit.text.floor_char_boundary(off);
                    self.edit.set_caret(clamped);
                    self.source_unfocused_top_rev = None;
                } else {
                    self.source_unfocused_top_rev = before_focus.is_none().then_some(self.edit_rev);
                }
                if before_focus.is_some() || tx.is_some() {
                    self.edit.focused = true;
                }
                self.mode = DocumentMode::Split;
                self.refresh_block_metadata();
                self.refresh_split_heading_offsets();
                (offset, target_idx)
            }
            DocumentMode::Source => {
                let caret = self.edit.focus.min(self.edit.text.len());
                self.selection = None;
                self.selection_drag = None;
                self.clear_editor_focus();
                self.pending_edit_snapshot = None;
                self.pending_source_snapshot = None;
                self.cached_source_snapshot = None;
                self.source_metadata_debounce_at = None;
                self.cached_preview_snapshot = None;
                self.split_preview_dirty = false;
                self.split_preview_debounce_at = None;
                self.split_preview_in_flight = None;
                self.split_scroll_lock = None;
                self.source_scroll_origin_y = None;
                self.blocks =
                    BlockStore::from_markdown(self.edit.text.clone(), &mut self.next_block_id);
                if record_history {
                    preview_block_ids = self.blocks.all_ids();
                }
                self.mode = DocumentMode::Split;
                self.clear_layout_caches();
                self.refresh_block_metadata();
                self.refresh_split_heading_offsets();
                let block_idx = self
                    .blocks
                    .map_source_offset_to_block(caret)
                    .map(|(idx, _, _)| idx);
                if tx.is_some() {
                    self.edit.focused = true;
                }
                (Some(caret), block_idx)
            }
            DocumentMode::Split => unreachable!(),
        };

        if record_history {
            let after_focus = Some(history::FocusAnchor::Source {
                anchor: self.edit.anchor.min(self.edit.text.len()),
                caret: self.edit.focus.min(self.edit.text.len()),
            });
            let diff = if preview_was_touched {
                history::ModeSwitchDiff::Touched
            } else {
                history::ModeSwitchDiff::None
            };
            let rev = self.edit_rev;
            let ts = now_ms();
            self.history.record_mode_switch(
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode,
                        to_mode: DocumentMode::Split,
                        diff: diff.clone(),
                        preview_block_ids: preview_block_ids.clone(),
                    },
                    before_focus,
                    after_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode: DocumentMode::Split,
                        to_mode: from_mode,
                        diff,
                        preview_block_ids,
                    },
                    before_focus: after_focus,
                    after_focus: before_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
            );
        }

        self.update_dirty_flag();
        self.sync_find_matches();
        if let Some(tx) = tx {
            let source_editor_key = self.source_editor_key();
            tx.focus(source_editor_key, false);
            let now = tx.clock();
            if let Some(offset) = mapped_offset {
                self.source_scroll_y = self.source_scroll_y_for_offset(offset);
                self.lock_split_scroll(ScrollOrigin::Source, now);
                self.scroll_source_to_offset(offset, tx);
            }
            if let Some(block_idx) = mapped_block_idx
                && block_idx > 0
            {
                let target_y = self.preview_scroll_y_for_block(block_idx);
                self.lock_split_scroll(ScrollOrigin::Source, now);
                let doc_scroll_key = self.document_scroll_key();
                tx.scroll_to_y(doc_scroll_key, target_y);
            }
        }
    }

    pub(crate) fn switch_to_preview(&mut self) {
        self.switch_to_preview_impl(None);
    }

    pub(crate) fn switch_to_preview_with_tx(&mut self, tx: &mut Tx) {
        self.switch_to_preview_impl(Some(tx));
    }

    fn switch_to_preview_impl(&mut self, tx: Option<&mut Tx>) {
        if self.mode == DocumentMode::Preview {
            return;
        }
        let from_mode = self.mode;
        let source_anchor = self.edit.anchor.min(self.edit.text.len());
        let source_caret = self.edit.focus.min(self.edit.text.len());
        let preserve_top = self.source_unfocused_top_rev == Some(self.edit_rev)
            && source_caret == self.edit.text.len();
        self.source_unfocused_top_rev = None;
        let before_focus = Some(history::FocusAnchor::Source {
            anchor: source_anchor,
            caret: source_caret,
        });

        let reuse_synced_split = from_mode == DocumentMode::Split && !self.split_preview_dirty;

        self.selection = None;
        self.selection_drag = None;
        self.clear_editor_focus();
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
        self.cached_source_snapshot = None;
        self.source_metadata_debounce_at = None;
        self.split_preview_dirty = false;
        self.split_preview_debounce_at = None;
        self.split_preview_in_flight = None;
        self.split_scroll_lock = None;
        self.cached_source_headings_dirty = false;
        self.cached_preview_snapshot = None;
        let text = std::mem::take(&mut self.edit.text);
        self.edit = TextEdit::new("");
        self.invalidate_source_line_starts();
        let deferred_source_text = if reuse_synced_split {
            self.blocks.is_touched().then_some(text)
        } else {
            self.blocks = BlockStore::from_markdown(text, &mut self.next_block_id);
            None
        };
        self.mode = DocumentMode::Preview;
        if !reuse_synced_split || self.cached_row_keys.len() != self.blocks.len() {
            self.refresh_block_metadata();
        }

        let mapped = if preserve_top {
            None
        } else {
            self.blocks.map_source_offset_to_block(source_caret)
        };
        let mapped_anchor = mapped.and_then(|(_, _, anchor)| anchor);
        let focus_key = self.apply_focus_anchor_state(mapped_anchor);
        let after_focus = self.current_focus_anchor();

        if self.history.has_any_entries() {
            let raw_source = match deferred_source_text {
                Some(t) => Arc::from(t),
                None => self.blocks.raw_source_arc(),
            };
            let preview_block_ids = self.blocks.all_ids();
            let rev = self.edit_rev;
            let ts = now_ms();
            self.history.record_mode_switch(
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode,
                        to_mode: DocumentMode::Preview,
                        diff: history::ModeSwitchDiff::Deferred(Arc::clone(&raw_source)),
                        preview_block_ids: preview_block_ids.clone(),
                    },
                    before_focus,
                    after_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
                history::HistoryEntry {
                    before_rev: rev,
                    after_rev: rev,
                    op: history::HistoryOp::ModeSwitch {
                        from_mode: DocumentMode::Preview,
                        to_mode: from_mode,
                        diff: history::ModeSwitchDiff::Deferred(raw_source),
                        preview_block_ids,
                    },
                    before_focus: after_focus,
                    after_focus: before_focus,
                    coalesce_key: None,
                    timestamp_ms: ts,
                },
            );
        }

        self.update_dirty_flag();
        self.sync_find_matches();
        if let Some(tx) = tx {
            if let Some(key) = focus_key {
                tx.focus(key, false);
            } else {
                tx.blur();
            }
            if let Some((block_idx, _, _)) = mapped
                && (block_idx > 0 || source_caret > 0)
                && let Some(row_key) = self.cached_row_keys.get(block_idx).cloned()
            {
                tx.scroll_key_to(row_key, 48.0);
            }
        }
    }

    pub(crate) fn mark_blocks_modified(&mut self) {
        self.blocks.mark_touched();
        self.copied_block = None;
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.refresh_dirty_after_edit();
        self.sync_find_matches();
    }

    pub(crate) fn mark_blocks_modified_for_indices(&mut self, block_indices: &[usize]) {
        self.blocks.mark_touched();
        self.copied_block = None;
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.refresh_dirty_after_edit();
        self.sync_find_matches_for_blocks(block_indices);
    }

    pub(crate) fn mark_block_modified(&mut self, block_id: u64) {
        self.blocks.mark_touched();
        self.copied_block = None;
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.refresh_dirty_after_edit();
        self.sync_find_matches_for_block(block_id);
    }

    fn update_source_metadata_or_mark_dirty(&mut self) {
        if self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES {
            self.recompute_source_text_stats();
            self.cached_source_headings_dirty = false;
            self.source_metadata_debounce_at = None;
            self.refresh_source_headings();
        } else {
            self.cached_source_stats_dirty.set(true);
            self.cached_source_headings_dirty = true;
        }
    }

    fn mark_source_modified_without_find_sync(&mut self) {
        self.invalidate_source_line_starts();
        self.copied_block = None;
        if self.mode == DocumentMode::Split {
            if self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES {
                self.recompute_source_text_stats();
                self.cached_source_headings_dirty = false;
                self.source_metadata_debounce_at = None;
                self.edit_rev = self.edit_rev.wrapping_add(1);
                self.split_preview_dirty = true;
            } else {
                self.cached_source_stats_dirty.set(true);
                self.cached_source_headings_dirty = true;
                self.edit_rev = self.edit_rev.wrapping_add(1);
                self.split_preview_dirty = true;
            }
        } else {
            self.edit_rev = self.edit_rev.wrapping_add(1);
            self.update_source_metadata_or_mark_dirty();
        }
        self.refresh_dirty_after_edit();
    }

    pub(crate) fn mark_source_modified(&mut self) {
        self.mark_source_modified_without_find_sync();
        self.sync_find_matches();
    }

    pub(crate) fn close_floating_overlays(&mut self) {
        self.link_popover = None;
        self.format_block_picker = false;
        self.alert_picker = None;
        self.code_lang_picker = None;
        self.block_menu = None;
    }

    pub(crate) fn block_menu_first_item_key(&self, pos: usize) -> Option<&'static str> {
        let count = self.blocks.len();
        if pos >= count {
            return None;
        }
        if self.blocks.is_rich_at(pos) {
            return Some("block-convert-para");
        }
        if pos > 0 {
            Some("block-menu-up")
        } else if pos + 1 < count {
            Some("block-menu-down")
        } else {
            Some("block-menu-copy")
        }
    }

    pub(crate) fn open_block_menu(&mut self, pos: usize) -> Option<&'static str> {
        let first_item = self.block_menu_first_item_key(pos)?;
        self.code_lang_picker = None;
        self.alert_picker = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.block_menu = Some(pos);
        Some(first_item)
    }

    pub(crate) fn format_block_picker_initial_key(&self, block_id: u64) -> Option<String> {
        let rich_kind = self
            .blocks
            .with_block_by_id(block_id, self.focused_block, |b| match b {
                EditorBlock::Rich { kind, .. } => Some(*kind),
                _ => None,
            })
            .flatten()?;
        let suffix = crate::format::format_block_choice_key_for_kind(rich_kind);
        Some(format!("format-block-{suffix}"))
    }

    pub(crate) fn open_format_block_picker(&mut self, block_id: u64) -> Option<String> {
        let target = self.format_block_picker_initial_key(block_id)?;
        self.link_popover = None;
        self.alert_picker = None;
        self.format_block_picker = true;
        Some(target)
    }

    pub(crate) fn open_alert_picker(&mut self, block_id: u64) -> Option<String> {
        let alert = self
            .blocks
            .with_block_by_id(block_id, self.focused_block, |b| match b {
                EditorBlock::Rich { kind, .. } => kind.alert_kind(),
                _ => None,
            })
            .flatten()?;
        self.block_menu = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.code_lang_picker = None;
        self.alert_picker = Some(block_id);
        Some(format!("alert-picker-{}", alert.css_slug()))
    }

    pub(crate) fn alert_group_range(&self, idx: usize) -> Option<std::ops::Range<usize>> {
        let crate::rich_md::BlockKindTag::Rich(kind) = self.blocks.kind_tag_at(idx)? else {
            return None;
        };
        let alert = kind.alert_kind()?;
        let mut start = idx;
        while start > 0 {
            let Some(crate::rich_md::BlockKindTag::Rich(cur_kind)) = self.blocks.kind_tag_at(start)
            else {
                break;
            };
            if !cur_kind.is_alert_continuation() {
                break;
            }
            let Some(crate::rich_md::BlockKindTag::Rich(prev_kind)) =
                self.blocks.kind_tag_at(start - 1)
            else {
                break;
            };
            if prev_kind.alert_kind() != Some(alert) {
                break;
            }
            start -= 1;
        }
        let mut end = idx + 1;
        while end < self.blocks.len() {
            let Some(crate::rich_md::BlockKindTag::Rich(next_kind)) = self.blocks.kind_tag_at(end)
            else {
                break;
            };
            if !next_kind.is_alert_continuation() || next_kind.alert_kind() != Some(alert) {
                break;
            }
            end += 1;
        }
        Some(start..end)
    }

    pub(crate) fn convert_rich_block_or_alert_group(
        &mut self,
        block_id: u64,
        target_kind: RichBlockKind,
    ) -> bool {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return false;
        };
        if let Some(range) = self.alert_group_range(idx) {
            if matches!(target_kind, RichBlockKind::Quote { .. }) {
                let tok = self.begin_splice_history(range.start, range.end);
                let target_alert = target_kind.alert_kind();
                for i in range.clone() {
                    if let Some(EditorBlock::Rich { id, kind, edit }) =
                        self.blocks.materialize_mut(i)
                    {
                        let id = *id;
                        *kind = RichBlockKind::Quote {
                            heading: kind.heading_level(),
                            alert: target_alert,
                            continuation: target_alert.is_some() && i > range.start,
                        };
                        if id == block_id {
                            edit.focused = true;
                        }
                        self.bump_block_rev(id);
                    }
                }
                self.focused_block = Some(block_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, range.end);
                return true;
            }
            let end = if idx + 1 < range.end {
                idx + 2
            } else {
                idx + 1
            };
            let tok = self.begin_splice_history(idx, end);
            if let Some(EditorBlock::Rich { kind, edit, .. }) = self.blocks.materialize_mut(idx) {
                *kind = kind.convert_preserving(target_kind);
                edit.focused = true;
            }
            self.bump_block_rev(block_id);
            if end == idx + 2
                && let Some(EditorBlock::Rich { id, kind, .. }) =
                    self.blocks.materialize_mut(idx + 1)
            {
                let next_id = *id;
                if let RichBlockKind::Quote { continuation, .. } = kind {
                    *continuation = false;
                }
                self.bump_block_rev(next_id);
            }
            self.focused_block = Some(block_id);
            self.refresh_block_metadata();
            self.mark_blocks_modified();
            self.finish_splice_history(tok, end);
            return true;
        }

        let snap = self.snapshot_block_for_history(block_id);
        let Some(EditorBlock::Rich { kind, edit, .. }) = self.blocks.materialize_mut(idx) else {
            return false;
        };
        *kind = kind.convert_preserving(target_kind);
        edit.focused = true;
        self.focused_block = Some(block_id);
        self.bump_block_rev(block_id);
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        true
    }

    pub(crate) fn open_code_lang_picker(&mut self, block_id: u64) -> &'static str {
        self.block_menu = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.alert_picker = None;
        self.code_lang_picker = Some(CodeLangPickerState::new(block_id));
        "code-lang-search"
    }

    pub(crate) fn has_rich_format_selection(&self) -> bool {
        if self.mode != DocumentMode::Preview {
            return false;
        }
        if let Some(lp) = &self.link_popover {
            return self
                .blocks
                .with_block_by_id(lp.block_id, self.focused_block, |b| {
                    matches!(b, EditorBlock::Rich { .. })
                })
                .unwrap_or(false);
        }
        let Some(fid) = self.focused_block else {
            return false;
        };
        self.blocks
            .with_block_by_id(fid, self.focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => {
                    active_slash_query(b, self.slash_dismissed_block).is_none()
                        && selection_range(edit).is_some()
                }
                _ => false,
            })
            .unwrap_or(false)
    }

    pub(crate) fn clear_editor_focus(&mut self) {
        self.commit_image_editor();
        self.flush_mermaid_preview_debounce(None);
        self.flush_math_preview_debounce(None);
        self.blocks.clear_focus();
        self.focused_block = None;
        self.focused_gutter_block = None;
        self.focused_table_toolbar = None;
        self.active_code_block = None;
        self.active_frontmatter_block = None;
        self.active_math_block = None;
        self.close_floating_overlays();
        self.block_drag = None;
    }

    pub(crate) fn toggle_frontmatter_collapsed(&mut self, block_id: u64) {
        if let Some(pos) = self
            .collapsed_frontmatter
            .iter()
            .position(|&id| id == block_id)
        {
            self.collapsed_frontmatter.remove(pos);
        } else {
            self.collapsed_frontmatter.push(block_id);
            if self.active_frontmatter_block == Some(block_id) {
                self.active_frontmatter_block = None;
            }
        }
        self.bump_block_rev(block_id);
    }

    #[inline]
    pub(crate) fn is_block_folded(&self, block_id: u64) -> bool {
        self.folded_blocks.contains(&block_id)
    }

    #[inline]
    pub(crate) fn visible_row_count(&self) -> usize {
        if self.folded_blocks.is_empty() {
            self.blocks.len()
        } else {
            self.cached_visible_blocks.len()
        }
    }

    #[inline]
    pub(crate) fn visible_block_at(&self, vis_idx: usize) -> Option<usize> {
        if self.folded_blocks.is_empty() {
            (vis_idx < self.blocks.len()).then_some(vis_idx)
        } else {
            self.cached_visible_blocks.get(vis_idx).copied()
        }
    }

    #[inline]
    pub(crate) fn visible_folded_descendant_count_at(&self, vis_idx: usize) -> usize {
        if self.folded_blocks.is_empty() {
            0
        } else {
            self.cached_visible_folded_counts
                .get(vis_idx)
                .copied()
                .unwrap_or(0)
        }
    }

    #[inline]
    pub(crate) fn visible_index_for_block(&self, block_idx: usize) -> Option<usize> {
        if self.folded_blocks.is_empty() {
            (block_idx < self.blocks.len()).then_some(block_idx)
        } else {
            self.cached_block_to_visible
                .get(block_idx)
                .copied()
                .flatten()
        }
    }

    pub(crate) fn visible_index_or_ancestor(&self, block_idx: usize) -> usize {
        if self.folded_blocks.is_empty() {
            return block_idx;
        }
        if let Some(vis) = self.visible_index_for_block(block_idx) {
            return vis;
        }
        let pos = self
            .cached_visible_blocks
            .partition_point(|&b| b <= block_idx);
        pos.saturating_sub(1)
    }

    pub(crate) fn rebuild_visible_rows(&mut self, bump_structure: bool) {
        let len = self.blocks.len();
        self.folded_blocks.retain(|&id| {
            self.blocks
                .position_by_id(id)
                .is_some_and(|idx| self.blocks.is_foldable_at(idx))
        });

        let scale = self.cached_text_scale;
        let prose_width = self.cached_prose_width;
        let line_height = self.cached_line_height;

        if self.folded_blocks.is_empty() {
            self.cached_visible_blocks.clear();
            self.cached_visible_folded_counts.clear();
            self.cached_block_to_visible.clear();
            if self.mode.shows_preview() {
                self.cached_row_heights =
                    self.blocks
                        .all_row_heights_with_layout(scale, prose_width, line_height);
                recompute_row_offsets_from(
                    &mut self.cached_row_offsets,
                    &self.cached_row_heights,
                    0,
                );
            }
        } else {
            let mut visible = Vec::with_capacity(len);
            let mut visible_folded_counts = Vec::with_capacity(len);
            let mut block_to_vis = vec![None; len];
            let mut idx = 0;
            while idx < len {
                let vis_idx = visible.len();
                visible.push(idx);
                block_to_vis[idx] = Some(vis_idx);
                if let Some(id) = self.blocks.id_at(idx)
                    && self.folded_blocks.contains(&id)
                    && let Some(range) = self.blocks.fold_range_at(idx)
                {
                    visible_folded_counts.push(range.len());
                    idx = range.end;
                } else {
                    visible_folded_counts.push(0);
                    idx += 1;
                }
            }
            self.cached_visible_blocks = visible;
            self.cached_visible_folded_counts = visible_folded_counts;
            self.cached_block_to_visible = block_to_vis;

            if self.mode.shows_preview() {
                let mut heights = Vec::with_capacity(self.cached_visible_blocks.len());
                for &b_idx in &self.cached_visible_blocks {
                    heights.push(self.blocks.estimate_slot_height_with_layout(
                        b_idx,
                        false,
                        scale,
                        prose_width,
                        line_height,
                    ));
                }
                self.cached_row_heights = heights;
                recompute_row_offsets_from(
                    &mut self.cached_row_offsets,
                    &self.cached_row_heights,
                    0,
                );
            }

            if let Some(focused_id) = self.focused_block
                && self
                    .blocks
                    .position_by_id(focused_id)
                    .is_some_and(|b_idx| self.visible_index_for_block(b_idx).is_none())
            {
                self.focused_block = None;
                self.blocks.clear_focus();
            }
            if let Some(active_id) = self.active_code_block
                && self
                    .blocks
                    .position_by_id(active_id)
                    .is_some_and(|b_idx| self.visible_index_for_block(b_idx).is_none())
            {
                self.active_code_block = None;
            }
            if let Some(active_id) = self.active_frontmatter_block
                && self
                    .blocks
                    .position_by_id(active_id)
                    .is_some_and(|b_idx| self.visible_index_for_block(b_idx).is_none())
            {
                self.active_frontmatter_block = None;
            }
            if let Some(active_id) = self.active_math_block
                && self
                    .blocks
                    .position_by_id(active_id)
                    .is_some_and(|b_idx| self.visible_index_for_block(b_idx).is_none())
            {
                self.active_math_block = None;
            }
        }

        if bump_structure {
            self.block_rects.clear();
            self.rich_field_doc_rects.clear();
            self.table_cell_doc_rects.clear();
            self.block_doc_y.clear();
            self.structure_rev = self.structure_rev.wrapping_add(1);
        }
    }

    pub(crate) fn toggle_fold_block(&mut self, block_id: u64) -> bool {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return false;
        };
        if !self.blocks.is_foldable_at(idx) {
            return false;
        }
        if !self.folded_blocks.remove(&block_id) {
            self.folded_blocks.insert(block_id);
        }
        self.rebuild_visible_rows(true);
        self.bump_block_rev(block_id);
        true
    }

    fn nearest_foldable_ancestor_id(&self, idx: usize) -> Option<u64> {
        if self.blocks.is_foldable_at(idx) {
            return self.blocks.id_at(idx);
        }
        for anc in (0..idx).rev() {
            if let Some(range) = self.blocks.fold_range_at(anc)
                && range.contains(&idx)
            {
                return self.blocks.id_at(anc);
            }
        }
        None
    }

    pub(crate) fn toggle_fold_active(&mut self) -> bool {
        if let Some(active_id) = self
            .active_block_id()
            .or(self.focused_gutter_block)
            .and_then(|id| self.blocks.position_by_id(id))
            .and_then(|idx| self.nearest_foldable_ancestor_id(idx))
        {
            return self.toggle_fold_block(active_id);
        }
        if let Some(heading_key) = self.active_heading_key().map(str::to_owned)
            && let Some(h) = self
                .cached_headings
                .iter()
                .find(|h| h.key == heading_key)
                .cloned()
        {
            return self.toggle_fold_block(h.block_id);
        }
        if let Some(first_id) = (0..self.blocks.len())
            .find(|&idx| self.blocks.is_foldable_at(idx))
            .and_then(|idx| self.blocks.id_at(idx))
        {
            return self.toggle_fold_block(first_id);
        }
        false
    }

    pub(crate) fn fold_all(&mut self) -> bool {
        let mut changed = false;
        let mut touched_ids = Vec::new();
        for idx in 0..self.blocks.len() {
            if self.blocks.is_foldable_at(idx)
                && let Some(id) = self.blocks.id_at(idx)
                && self.folded_blocks.insert(id)
            {
                changed = true;
                touched_ids.push(id);
            }
        }
        if !changed {
            return false;
        }
        self.rebuild_visible_rows(true);
        for id in touched_ids {
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn unfold_all(&mut self) -> bool {
        if self.folded_blocks.is_empty() {
            return false;
        }
        let touched_ids: Vec<u64> = self.folded_blocks.drain().collect();
        self.rebuild_visible_rows(true);
        for id in touched_ids {
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn unfold_ancestors_of_block(&mut self, target_idx: usize) -> bool {
        if self.folded_blocks.is_empty() || target_idx >= self.blocks.len() {
            return false;
        }
        let mut to_unfold = Vec::new();
        for &folded_id in &self.folded_blocks {
            if let Some(anc_idx) = self.blocks.position_by_id(folded_id)
                && anc_idx < target_idx
                && let Some(range) = self.blocks.fold_range_at(anc_idx)
                && range.contains(&target_idx)
            {
                to_unfold.push(folded_id);
            }
        }
        if to_unfold.is_empty() {
            return false;
        }
        for id in &to_unfold {
            self.folded_blocks.remove(id);
        }
        self.rebuild_visible_rows(true);
        for id in to_unfold {
            self.bump_block_rev(id);
        }
        true
    }

    pub(crate) fn unfold_ancestors_of_block_id(&mut self, block_id: u64) -> bool {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return false;
        };
        self.unfold_ancestors_of_block(idx)
    }

    pub(crate) fn unfold_ancestors_of_heading_key(&mut self, key: &str) -> bool {
        let Some(block_idx) = self
            .cached_headings
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.block_index)
        else {
            return false;
        };
        self.unfold_ancestors_of_block(block_idx)
    }

    fn set_footnote_notice(&mut self, notice: DocumentNotice) {
        if !matches!(self.notice, Some(DocumentNotice::ExternalChange { .. })) {
            self.notice = Some(notice);
        }
    }

    fn clear_footnote_notice(&mut self) {
        if matches!(
            self.notice,
            Some(
                DocumentNotice::FootnoteDefNotFound { .. }
                    | DocumentNotice::FootnoteRefNotFound { .. }
            )
        ) {
            self.notice = None;
        }
    }

    pub(crate) fn jump_to_footnote_def(&mut self, label: &str, tx: &mut Tx) -> bool {
        let Some(block_id) = self.blocks.find_footnote_def_id(label) else {
            self.set_footnote_notice(DocumentNotice::FootnoteDefNotFound {
                label: label.to_owned(),
            });
            return false;
        };
        self.clear_footnote_notice();
        if let Some(idx) = self.blocks.position_by_id(block_id) {
            self.unfold_ancestors_of_block(idx);
            if let Some(row_key) = self.cached_row_keys.get(idx).cloned() {
                let scroll_key = self.document_scroll_key();
                let scoped_row = self.scoped_row_key(&row_key);
                tx.scroll_center_in(scroll_key, scoped_row);
            }
        }
        self.bump_block_rev(block_id);
        true
    }

    pub(crate) fn jump_to_footnote_ref(&mut self, label: &str, tx: &mut Tx) -> bool {
        let Some(block_id) = self.blocks.find_footnote_ref_block_id(label) else {
            self.set_footnote_notice(DocumentNotice::FootnoteRefNotFound {
                label: label.to_owned(),
            });
            return false;
        };
        self.clear_footnote_notice();
        if let Some(idx) = self.blocks.position_by_id(block_id) {
            self.unfold_ancestors_of_block(idx);
            if let Some(row_key) = self.cached_row_keys.get(idx).cloned() {
                let scroll_key = self.document_scroll_key();
                let scoped_row = self.scoped_row_key(&row_key);
                tx.scroll_center_in(scroll_key, scoped_row);
            }
        }
        self.bump_block_rev(block_id);
        true
    }

    pub(crate) fn open_image_editor(&mut self, block_id: u64, field: ImageEditorField) -> bool {
        if self
            .image_editor
            .as_ref()
            .is_some_and(|ed| ed.block_id == block_id)
        {
            if let Some(ed) = self.image_editor.as_mut() {
                ed.active_field = field;
                ed.alt_edit.focused = field == ImageEditorField::Alt;
                ed.url_edit.focused = field == ImageEditorField::Url;
            }
            self.bump_block_rev(block_id);
            return true;
        }
        self.commit_image_editor();
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return false;
        };
        let info = self
            .blocks
            .with_block(idx, self.focused_block, |b| match b {
                EditorBlock::Image { alt, url, .. } => Some((alt.clone(), url.clone())),
                _ => None,
            })
            .flatten();
        let Some((alt, url)) = info else {
            return false;
        };
        let before_snapshot = self.snapshot_block_for_history(block_id);
        self.selection = None;
        self.selection_drag = None;
        self.flush_math_preview_debounce(None);
        self.blocks.clear_focus();
        self.active_code_block = None;
        self.active_frontmatter_block = None;
        self.active_math_block = None;
        self.focused_gutter_block = None;
        self.focused_table_toolbar = None;
        self.close_floating_overlays();
        self.focused_block = Some(block_id);
        let mut alt_edit = TextEdit::new(alt);
        let alt_len = alt_edit.text.len();
        alt_edit.set_caret(alt_len);
        alt_edit.focused = field == ImageEditorField::Alt;
        let mut url_edit = TextEdit::new(url);
        let url_len = url_edit.text.len();
        url_edit.set_caret(url_len);
        url_edit.focused = field == ImageEditorField::Url;
        self.image_editor = Some(ImageBlockEditorState {
            block_id,
            alt_edit,
            url_edit,
            active_field: field,
            before_snapshot,
        });
        self.bump_block_rev(block_id);
        self.refresh_single_block_metadata(block_id);
        true
    }

    pub(crate) fn sync_image_editor_edits(&mut self) -> bool {
        let Some(ed) = self.image_editor.as_ref() else {
            return false;
        };
        let block_id = ed.block_id;
        let next_alt = ed.alt_edit.text.clone();
        let draft_url = ed.url_edit.text.clone();
        let mut alt_changed = false;
        let mut url_draft_differs = false;
        if let Some(EditorBlock::Image { alt, url, .. }) =
            self.blocks.materialize_by_id_mut(block_id)
        {
            if *alt != next_alt {
                *alt = next_alt;
                alt_changed = true;
            }
            url_draft_differs = *url != draft_url;
        }
        if alt_changed {
            self.bump_block_rev(block_id);
            self.mark_block_modified(block_id);
        } else if url_draft_differs {
            self.bump_block_rev(block_id);
        }
        alt_changed
    }

    pub(crate) fn commit_image_editor(&mut self) -> bool {
        let Some(ed) = self.image_editor.take() else {
            return false;
        };
        let block_id = ed.block_id;
        let next_alt = ed.alt_edit.text.clone();
        let next_url = ed.url_edit.text.clone();
        let mut changed_from_orig = false;
        if let Some((
            _,
            EditorBlock::Image {
                alt: orig_alt,
                url: orig_url,
                ..
            },
            _,
            _,
        )) = ed.before_snapshot.as_ref()
            && (*orig_alt != next_alt || *orig_url != next_url)
        {
            changed_from_orig = true;
        }
        if let Some(EditorBlock::Image { alt, url, .. }) =
            self.blocks.materialize_by_id_mut(block_id)
            && (*alt != next_alt || *url != next_url)
        {
            if *url != next_url {
                self.cached_image_key_index = None;
            }
            *alt = next_alt;
            *url = next_url;
            self.mark_block_modified(block_id);
        }
        if changed_from_orig {
            self.record_block_history(ed.before_snapshot, false);
        }
        if self.focused_block == Some(block_id) {
            self.focused_block = None;
        }
        self.bump_block_rev(block_id);
        self.refresh_single_block_metadata(block_id);
        true
    }

    pub(crate) fn record_staged_assets_dir(&mut self, dir: std::sync::Arc<tempfile::TempDir>) {
        if !self
            .staged_assets_dirs
            .iter()
            .any(|existing| existing.path() == dir.path())
        {
            self.staged_assets_dirs.push(dir);
        }
    }

    pub(crate) fn rewrite_staged_image_urls(&mut self, replacements: &[(String, String)]) -> bool {
        if replacements.is_empty() {
            return false;
        }
        match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                let mut touched = false;
                for (old, new) in replacements {
                    let formatted_new = crate::format::format_markdown_destination(new);
                    let wrapped_old = format!("<{old}>");
                    if self.edit.text.contains(&wrapped_old) {
                        self.edit.text = self.edit.text.replace(&wrapped_old, &formatted_new);
                        touched = true;
                    }
                    if self.edit.text.contains(old.as_str()) {
                        self.edit.text = self.edit.text.replace(old.as_str(), &formatted_new);
                        touched = true;
                    }
                }
                if touched {
                    let len = self.edit.text.len();
                    self.edit.anchor = self.edit.anchor.min(len);
                    self.edit.focus = self.edit.focus.min(len);
                    self.cached_source_snapshot = None;
                    self.invalidate_source_line_starts();
                    if self.mode == DocumentMode::Split {
                        self.sync_split_preview_now();
                    }
                }
                touched
            }
            DocumentMode::Preview => {
                if let Some(ed) = self.image_editor.as_mut() {
                    for (old, new) in replacements {
                        if ed.url_edit.text.contains(old.as_str()) {
                            ed.url_edit.text = ed.url_edit.text.replace(old.as_str(), new);
                            let len = ed.url_edit.text.len();
                            ed.url_edit.anchor = ed.url_edit.anchor.min(len);
                            ed.url_edit.focus = ed.url_edit.focus.min(len);
                        }
                    }
                }
                let changed_ids = self.blocks.rewrite_urls(replacements);
                for id in &changed_ids {
                    self.bump_block_rev(*id);
                }
                if !changed_ids.is_empty() {
                    self.cached_preview_snapshot = None;
                    self.cached_image_key_index = None;
                }
                !changed_ids.is_empty()
            }
        }
    }

    fn ensure_image_key_index(&mut self, policy: &crate::image_loader::RemoteImagePolicy) {
        let policy_key = ImageResolvePolicyKey::from(policy);
        let doc_path = self.path();
        let cache_valid = self.cached_image_key_index.as_ref().is_some_and(|index| {
            index.policy == policy_key && index.doc_path.as_deref() == doc_path
        });
        if cache_valid {
            return;
        }
        let mut by_key: HashMap<crate::image_loader::ImageSourceKey, Vec<u64>> = HashMap::new();
        #[cfg(test)]
        let mut resolved_count = 0usize;
        for entry in &self.cached_image_blocks {
            let Some(idx) = self.blocks.position_by_id(entry.block_id) else {
                continue;
            };
            let Some((block_id, _, url)) = self.blocks.image_info_at(idx) else {
                continue;
            };
            #[cfg(test)]
            {
                resolved_count += 1;
            }
            if let Ok(key) = crate::image_loader::resolve_image_source(url, doc_path, policy) {
                by_key.entry(key).or_default().push(block_id);
            }
        }
        let doc_path_owned = doc_path.map(Path::to_path_buf);
        #[cfg(test)]
        {
            self.image_source_resolve_count += resolved_count;
        }
        self.cached_image_key_index = Some(CachedImageKeyIndex {
            doc_path: doc_path_owned,
            policy: policy_key,
            by_key,
        });
    }

    pub(crate) fn update_image_block_heights(
        &mut self,
        loader: &crate::image_loader::ImageLoader,
        completed: &std::collections::HashSet<crate::image_loader::ImageSourceKey>,
        prose_w: f32,
    ) -> bool {
        if !self.mode.shows_preview() || completed.is_empty() || self.cached_image_blocks.is_empty()
        {
            return false;
        }
        let vis_len = self.visible_row_count();
        if self.cached_row_heights.len() != vis_len {
            return false;
        }
        let policy = loader.policy();
        self.ensure_image_key_index(&policy);

        let mut matched: Vec<(crate::image_loader::ImageSourceKey, u64)> = Vec::new();
        if let Some(index) = self.cached_image_key_index.as_ref() {
            if completed.len() <= index.by_key.len() {
                for key in completed {
                    if let Some(block_ids) = index.by_key.get(key) {
                        for &block_id in block_ids {
                            matched.push((key.clone(), block_id));
                        }
                    }
                }
            } else {
                for (key, block_ids) in &index.by_key {
                    if completed.contains(key) {
                        for &block_id in block_ids {
                            matched.push((key.clone(), block_id));
                        }
                    }
                }
            }
        }
        if matched.is_empty() {
            return false;
        }

        let editing_id = self.image_editor.as_ref().map(|e| e.block_id);
        let mut earliest_changed: Option<usize> = None;
        for (key, block_id) in &matched {
            let Some(idx) = self.blocks.position_by_id(*block_id) else {
                continue;
            };
            let Some((_, alt, _)) = self.blocks.image_info_at(idx) else {
                continue;
            };
            #[cfg(test)]
            {
                self.image_height_block_inspect_count += 1;
            }
            let prev_tag = idx.checked_sub(1).and_then(|i| self.blocks.kind_tag_at(i));
            let cur_tag = self.blocks.kind_tag_at(idx);
            let top_gap = cur_tag
                .map(|cur| crate::rich_md::collapsed_gap_for_tags(prev_tag, cur))
                .unwrap_or(0.0);
            let state = loader.peek_key(key);
            let content_h = crate::image_loader::estimate_image_block_height(
                state.as_ref(),
                !alt.is_empty(),
                editing_id == Some(*block_id),
                prose_w,
            );
            let new_row_h = top_gap + content_h;
            if let Some(vis_idx) = self.visible_index_for_block(idx)
                && (self.cached_row_heights[vis_idx] - new_row_h).abs() > 0.5
            {
                self.cached_row_heights[vis_idx] = new_row_h;
                earliest_changed = Some(earliest_changed.map_or(vis_idx, |e| e.min(vis_idx)));
            }
            self.bump_block_rev(*block_id);
        }
        if let Some(start) = earliest_changed {
            recompute_row_offsets_from(
                &mut self.cached_row_offsets,
                &self.cached_row_heights,
                start,
            );
            true
        } else {
            false
        }
    }

    pub(crate) fn set_code_block_language(&mut self, block_id: u64, lang: &str) -> bool {
        let snap = self.snapshot_block_for_history(block_id);
        let trimmed = lang.split_whitespace().next().unwrap_or("").trim();
        let next_lang = if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("plain")
            || trimmed.eq_ignore_ascii_case("plaintext")
            || trimmed.eq_ignore_ascii_case("text")
            || trimmed.eq_ignore_ascii_case("txt")
        {
            None
        } else {
            Some(trimmed.to_owned())
        };
        let Some(EditorBlock::Code {
            language, fence, ..
        }) = self.blocks.materialize_by_id_mut(block_id)
        else {
            return false;
        };
        let was_mermaid = mermaid::is_mermaid_language(language.as_deref());
        let now_mermaid = mermaid::is_mermaid_language(next_lang.as_deref());
        *language = next_lang.clone();
        blocks::set_fence_language(fence, next_lang.as_deref());
        self.mermaid_preview_debounce.remove(&block_id);
        self.bump_block_rev(block_id);
        if was_mermaid != now_mermaid {
            self.refresh_block_metadata();
        }
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        true
    }

    pub(crate) fn focus_rich_block(&mut self, block_id: u64, caret: Option<usize>) {
        self.commit_image_editor();
        self.flush_mermaid_preview_debounce(None);
        self.flush_math_preview_debounce(None);
        self.selection = None;
        self.selection_drag = None;
        self.blocks.clear_focus_except(Some(block_id));
        if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_by_id_mut(block_id) {
            edit.focused = true;
            if let Some(pos) = caret {
                let clamped = edit.text.floor_char_boundary(pos);
                edit.set_caret(clamped);
            }
        }
        self.focused_block = Some(block_id);
        self.focused_table_toolbar = None;
        self.active_code_block = None;
        self.active_frontmatter_block = None;
        self.active_math_block = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.alert_picker = None;
        self.code_lang_picker = None;
        self.block_menu = None;
    }

    pub(crate) fn exit_table_focus(&mut self, block_id: u64, forward: bool, tx: &mut Tx) {
        if let Some(table) = crate::table::find_table_mut(&mut self.blocks, block_id) {
            table.clear_focus();
        }
        self.focused_block = None;
        self.focused_table_toolbar = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.bump_block_rev(block_id);

        let target = self.blocks.position_by_id(block_id).and_then(|idx| {
            let target_idx = if forward {
                ((idx + 1)..self.blocks.len()).find(|&i| {
                    self.blocks.is_rich_at(i)
                        || self.blocks.is_code_at(i)
                        || self.blocks.is_table_at(i)
                })
            } else {
                (0..idx).rev().find(|&i| {
                    self.blocks.is_rich_at(i)
                        || self.blocks.is_code_at(i)
                        || self.blocks.is_table_at(i)
                })
            }?;
            let target_id = self.blocks.id_at(target_idx)?;
            if self.blocks.is_rich_at(target_idx) {
                Some((0u8, target_id))
            } else if self.blocks.is_code_at(target_idx) {
                Some((1u8, target_id))
            } else if self.blocks.is_table_at(target_idx) {
                Some((2u8, target_id))
            } else {
                None
            }
        });

        match target {
            Some((0, next_id)) => {
                let caret = if forward { Some(0) } else { Some(usize::MAX) };
                self.focus_rich_block(next_id, caret);
                self.bump_block_rev(next_id);
                let key = format!("rich-block-{next_id}");
                tx.focus(key.clone(), false);
                tx.scroll_into_view(key);
            }
            Some((1, next_id)) => {
                let key = format!("code-block-{next_id}");
                tx.focus(key.clone(), false);
                tx.scroll_into_view(key);
            }
            Some((2, next_id)) => {
                let key = format!("rich-table-{next_id}");
                tx.focus(key.clone(), false);
                tx.scroll_into_view(key);
            }
            _ => {
                tx.focus(format!("rich-table-{block_id}"), false);
            }
        }
    }

    pub(crate) fn cleanup_removed_block(&mut self, removed_id: u64) {
        if self.focused_block == Some(removed_id) {
            self.focused_block = None;
        }
        if self.focused_gutter_block == Some(removed_id) {
            self.focused_gutter_block = None;
        }
        if self.focused_table_toolbar == Some(removed_id) {
            self.focused_table_toolbar = None;
        }
        if self.active_code_block == Some(removed_id) {
            self.active_code_block = None;
        }
        if self.active_frontmatter_block == Some(removed_id) {
            self.active_frontmatter_block = None;
        }
        if self.active_math_block == Some(removed_id) {
            self.active_math_block = None;
        }
        self.math_preview_debounce.remove(&removed_id);
        self.expanded_code.retain(|id| *id != removed_id);
        self.collapsed_frontmatter.retain(|id| *id != removed_id);
        if self.copied_block == Some(removed_id) {
            self.copied_block = None;
        }
    }

    pub(crate) fn cleanup_removed_blocks(&mut self, removed_ids: &[u64]) {
        if removed_ids.is_empty() {
            return;
        }
        if self.expanded_code.is_empty() {
            if let Some(id) = self.focused_block
                && removed_ids.contains(&id)
            {
                self.focused_block = None;
            }
            if let Some(id) = self.focused_table_toolbar
                && removed_ids.contains(&id)
            {
                self.focused_table_toolbar = None;
            }
            if let Some(id) = self.active_code_block
                && removed_ids.contains(&id)
            {
                self.active_code_block = None;
            }
            if let Some(id) = self.active_frontmatter_block
                && removed_ids.contains(&id)
            {
                self.active_frontmatter_block = None;
            }
            if let Some(id) = self.active_math_block
                && removed_ids.contains(&id)
            {
                self.active_math_block = None;
            }
            for id in removed_ids {
                self.math_preview_debounce.remove(id);
            }
            self.collapsed_frontmatter
                .retain(|id| !removed_ids.contains(id));
            if let Some(id) = self.copied_block
                && removed_ids.contains(&id)
            {
                self.copied_block = None;
            }
            return;
        }
        let removed_set: HashSet<u64> = removed_ids.iter().copied().collect();
        if let Some(id) = self.focused_block
            && removed_set.contains(&id)
        {
            self.focused_block = None;
        }
        if let Some(id) = self.focused_table_toolbar
            && removed_set.contains(&id)
        {
            self.focused_table_toolbar = None;
        }
        if let Some(id) = self.active_code_block
            && removed_set.contains(&id)
        {
            self.active_code_block = None;
        }
        if let Some(id) = self.active_frontmatter_block
            && removed_set.contains(&id)
        {
            self.active_frontmatter_block = None;
        }
        if let Some(id) = self.active_math_block
            && removed_set.contains(&id)
        {
            self.active_math_block = None;
        }
        self.math_preview_debounce
            .retain(|id, _| !removed_set.contains(id));
        self.expanded_code.retain(|id| !removed_set.contains(id));
        self.collapsed_frontmatter
            .retain(|id| !removed_set.contains(id));
        if let Some(id) = self.copied_block
            && removed_set.contains(&id)
        {
            self.copied_block = None;
        }
    }

    pub(crate) fn rich_field_window_rect(&self, block_id: u64) -> Option<[f32; 4]> {
        self.rich_field_doc_rects
            .get(&block_id)
            .map(|r| [r[0], r[1] + self.canvas_y, r[2], r[3]])
    }

    #[cfg(test)]
    pub(crate) fn record_table_cell_doc_rect(
        &mut self,
        block_id: u64,
        r: usize,
        c: usize,
        rect: [f32; 4],
    ) {
        self.table_cell_doc_rects
            .entry(block_id)
            .or_default()
            .record_cell(r, c, rect);
    }

    pub(crate) fn record_table_row_doc_bounds(
        &mut self,
        block_id: u64,
        r: usize,
        bounds: [f32; 2],
    ) {
        self.table_cell_doc_rects
            .entry(block_id)
            .or_default()
            .record_row(r, bounds);
    }

    pub(crate) fn record_table_col_bounds(&mut self, block_id: u64, c: usize, bounds: [f32; 2]) {
        self.table_cell_doc_rects
            .entry(block_id)
            .or_default()
            .record_col(c, bounds);
    }

    pub(crate) fn sync_table_window_for_block(
        &mut self,
        block_id: u64,
        viewport_h: f32,
        text_scale: f32,
    ) -> bool {
        let Some(&current_window) = self.table_body_windows.get(&block_id) else {
            return false;
        };
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            self.table_body_windows.remove(&block_id);
            return false;
        };
        let Some(vis_idx) = self.visible_index_for_block(idx) else {
            return false;
        };
        let table_top_doc_y = self.block_doc_y.get(&block_id).copied().unwrap_or_else(|| {
            48.0 + self.cached_row_offsets.get(vis_idx).copied().unwrap_or(0.0)
                + self.blocks.collapsed_gap_at(idx)
        });
        let table_top_window_y = self.canvas_y + table_top_doc_y;
        let next_window = self
            .blocks
            .with_block(idx, self.focused_block, |b| match b {
                EditorBlock::Table { table, .. }
                    if table.rows.len() > table::TABLE_VIRTUALIZE_MIN_BODY_ROWS =>
                {
                    let win = table::compute_table_body_window(
                        table,
                        table_top_window_y,
                        viewport_h,
                        text_scale,
                        760.0,
                        Some(current_window),
                    );
                    Some((win.start_r, win.end_r))
                }
                _ => None,
            })
            .flatten();
        match next_window {
            Some(next) if next != current_window => {
                self.table_body_windows.insert(block_id, next);
                true
            }
            Some(_) => false,
            None => {
                self.table_body_windows.remove(&block_id);
                false
            }
        }
    }

    pub(crate) fn sync_table_windows_from_scroll(
        &mut self,
        viewport_h: f32,
        text_scale: f32,
    ) -> bool {
        if self.table_body_windows.is_empty() {
            return false;
        }
        let ids: Vec<u64> = self.table_body_windows.keys().copied().collect();
        let mut changed = false;
        for block_id in ids {
            if self.sync_table_window_for_block(block_id, viewport_h, text_scale) {
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn sync_table_layout_dims(
        &mut self,
        block_id: u64,
        row_count: usize,
        col_count: usize,
    ) {
        if row_count == 0 || col_count == 0 {
            self.table_cell_doc_rects.remove(&block_id);
            return;
        }
        if let Some(table_rects) = self.table_cell_doc_rects.get_mut(&block_id) {
            table_rects.sync_dims(row_count, col_count);
        }
    }

    pub(crate) fn sync_table_layout_cols(&mut self, block_id: u64, col_count: usize) {
        if col_count == 0 {
            self.table_cell_doc_rects.remove(&block_id);
            return;
        }
        if let Some(table_rects) = self.table_cell_doc_rects.get_mut(&block_id) {
            table_rects.sync_cols(col_count);
        }
    }

    pub(crate) fn table_cell_window_rect(
        &self,
        block_id: u64,
        r: usize,
        c: usize,
    ) -> Option<[f32; 4]> {
        self.table_cell_doc_rects
            .get(&block_id)?
            .cell_doc_rect(r, c)
            .map(|rect| [rect[0], rect[1] + self.canvas_y, rect[2], rect[3]])
    }

    pub(crate) fn hit_test_table_cell(
        &self,
        block_id: u64,
        wx: f32,
        wy: f32,
    ) -> Option<(usize, usize, [f32; 4])> {
        let table_rects = self.table_cell_doc_rects.get(&block_id)?;
        let (r, c, doc_rect) = table_rects.hit_test(wx, wy - self.canvas_y)?;
        Some((
            r,
            c,
            [
                doc_rect[0],
                doc_rect[1] + self.canvas_y,
                doc_rect[2],
                doc_rect[3],
            ],
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn hit_test_table_cell_offset(
        &self,
        block_id: u64,
        r: usize,
        c: usize,
        rect: [f32; 4],
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> usize {
        self.blocks
            .with_block_by_id(block_id, self.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => table.cell(r, c).map(|cell| {
                    let style = table::cell_text_style(r == 0, k);
                    let col_align = table
                        .alignments
                        .get(c)
                        .copied()
                        .unwrap_or(table::TableAlign::None)
                        .to_rune_align();
                    hit_test_rich_edit(
                        cell,
                        style,
                        rich_style,
                        col_align,
                        true,
                        sans,
                        mono,
                        (rect[2] - 2.0 * table::CELL_PAD_X).max(1.0),
                        (rect[3] - 2.0 * table::CELL_PAD_Y).max(1.0),
                        (wx - rect[0] - table::CELL_PAD_X).max(0.0),
                        (wy - rect[1] - table::CELL_PAD_Y).max(0.0),
                    )
                }),
                _ => None,
            })
            .flatten()
            .unwrap_or(0)
    }

    pub(crate) fn shift_anchor(&self) -> Option<selection::DocPoint> {
        self.selection
            .as_ref()
            .map(|sel| match sel {
                selection::PreviewSelection::Blocks(b) => b.anchor,
                selection::PreviewSelection::TableCells(t) => selection::DocPoint {
                    block_id: t.block_id,
                    offset: 1,
                },
            })
            .or_else(|| {
                self.focused_block.map(|fid| {
                    let offset = self
                        .blocks
                        .with_block_by_id(fid, self.focused_block, |b| {
                            b.rich_edit().map_or(1, |e| e.anchor)
                        })
                        .unwrap_or(1);
                    selection::DocPoint {
                        block_id: fid,
                        offset,
                    }
                })
            })
    }

    pub(crate) fn is_primary_drag_down(d: &Drag, ignore_touch: bool, tx: &mut Tx) -> bool {
        if d.phase != Phase::Down || (ignore_touch && d.touch()) {
            tx.live_only();
            return false;
        }
        true
    }

    pub(crate) fn apply_drag_selection(
        &mut self,
        next: selection::PreviewSelection,
        clear_text_selection: bool,
        tx: &mut Tx,
    ) -> bool {
        let focus_active = self.focused_block.is_some();
        if self.selection == Some(next) && !focus_active {
            tx.live_only();
            return false;
        }
        self.selection = Some(next);
        if focus_active {
            self.clear_editor_focus();
            tx.blur();
        }
        if clear_text_selection {
            tx.clear_text_selection();
        }
        true
    }

    pub(crate) fn atomic_drag_start(&mut self, block_id: u64, d: &Drag, tx: &mut Tx) {
        if !Self::is_primary_drag_down(d, true, tx) {
            return;
        }
        if tx.mods().shift
            && let Some(anchor) = self.shift_anchor()
            && anchor.block_id != block_id
        {
            self.selection = Some(selection::PreviewSelection::Blocks(
                selection::MultiBlockSelection {
                    anchor,
                    focus: selection::DocPoint {
                        block_id,
                        offset: 1,
                    },
                },
            ));
            self.selection_drag = None;
            self.clear_editor_focus();
            tx.blur();
            return;
        }
        let start_window = self
            .block_window_rect(block_id)
            .map_or([d.start_x, d.start_y], |r| {
                [r[0] + d.start_x, r[1] + d.start_y]
            });
        self.selection_drag = Some(selection::SelectionDrag::AtomicBlock {
            block_id,
            start_window,
            active_multi: false,
        });
    }

    pub(crate) fn block_window_rect(&self, block_id: u64) -> Option<[f32; 4]> {
        let is_rich = self
            .blocks
            .position_by_id(block_id)
            .is_some_and(|i| self.blocks.is_rich_at(i));
        if is_rich && let Some(rect) = self.rich_field_window_rect(block_id) {
            return Some(rect);
        }
        let r = self.block_rects.get(&block_id)?;
        let y = self
            .block_doc_y
            .get(&block_id)
            .map_or(r[1], |doc_y| *doc_y + self.canvas_y);
        Some([r[0], y, r[2], r[3]])
    }

    pub(crate) fn hit_test_doc_point(
        &self,
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> Option<selection::DocPoint> {
        let mut scan = HitBlockScan::default();
        for (&block_id, r) in &self.block_rects {
            if let Some(idx) = self.blocks.position_by_id(block_id) {
                let rect = if self.blocks.is_rich_at(idx)
                    && let Some(rich_rect) = self.rich_field_window_rect(block_id)
                {
                    rich_rect
                } else {
                    let y = self
                        .block_doc_y
                        .get(&block_id)
                        .map_or(r[1], |doc_y| *doc_y + self.canvas_y);
                    [r[0], y, r[2], r[3]]
                };
                scan.visit(idx, block_id, rect, wy);
            }
        }
        if scan.is_empty() {
            for &block_id in self.rich_field_doc_rects.keys() {
                if let Some(idx) = self.blocks.position_by_id(block_id)
                    && let Some(rect) = self.rich_field_window_rect(block_id)
                {
                    scan.visit(idx, block_id, rect, wy);
                }
            }
        }
        let (target_idx, target_id, target_rect, edge_hint) = scan.finish(wy)?;

        self.blocks
            .with_block(target_idx, self.focused_block, |block| match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    let r = self
                        .rich_field_window_rect(target_id)
                        .unwrap_or(target_rect);
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => edit.text.len(),
                        None if wy <= r[1] => 0,
                        None if wy >= r[1] + r[3] => edit.text.len(),
                        None => hit_test_rich_edit(
                            edit,
                            rich_text_style_with_line_height(*kind, k, self.cached_line_height),
                            rich_style,
                            Align::Start,
                            false,
                            sans,
                            mono,
                            r[2],
                            r[3],
                            wx - r[0],
                            wy - r[1],
                        ),
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
                _ => {
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => usize::MAX,
                        None => 1,
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
            })
    }

    pub(crate) fn focused_link_at_window_point(
        &self,
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> Option<String> {
        let focused_id = self.focused_block?;
        if let Some(rect) = self.rich_field_window_rect(focused_id)
            && wx >= rect[0]
            && wx <= rect[0] + rect[2]
            && wy >= rect[1]
            && wy <= rect[1] + rect[3]
        {
            let target = self.hit_test_doc_point(wx, wy, sans, mono, rich_style, k)?;
            if target.block_id != focused_id {
                return None;
            }
            return self
                .blocks
                .with_block_by_id(focused_id, self.focused_block, |b| {
                    b.rich_edit()
                        .and_then(|edit| link_at_offset(edit, target.offset))
                        .map(str::to_owned)
                })
                .flatten();
        }
        let (r, c) = self
            .blocks
            .with_block_by_id(focused_id, self.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => Some(table.active_cell),
                _ => None,
            })
            .flatten()?;
        let rect = self.table_cell_window_rect(focused_id, r, c)?;
        if wx < rect[0] || wx > rect[0] + rect[2] || wy < rect[1] || wy > rect[1] + rect[3] {
            return None;
        }
        let offset = self
            .hit_test_table_cell_offset(focused_id, r, c, rect, wx, wy, sans, mono, rich_style, k);
        self.blocks
            .with_block_by_id(focused_id, self.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => table
                    .cell(r, c)
                    .and_then(|cell| link_at_offset(cell, offset))
                    .map(str::to_owned),
                _ => None,
            })
            .flatten()
    }

    pub(crate) fn select_all_blocks(&mut self, tx: &mut Tx) -> bool {
        let len = self.blocks.len();
        if len == 0 {
            return false;
        }
        let Some(first_id) = self.blocks.id_at(0) else {
            return false;
        };
        let last_idx = len - 1;
        let Some(last_id) = self.blocks.id_at(last_idx) else {
            return false;
        };
        let last_len = self
            .blocks
            .with_block(last_idx, self.focused_block, |b| {
                b.rich_edit().map_or(usize::MAX, |e| e.text.len())
            })
            .unwrap_or(usize::MAX);
        if len == 1 && self.blocks.is_rich_at(0) {
            self.focus_rich_block(first_id, None);
            if let Some(EditorBlock::Rich { edit, .. }) =
                self.blocks.materialize_by_id_mut(first_id)
            {
                edit.set_selection(0, last_len);
                edit.focused = true;
            }
            self.bump_block_rev(first_id);
            tx.focus(format!("rich-block-{first_id}"), false);
            return true;
        }
        self.clear_editor_focus();
        self.selection_drag = None;
        self.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: first_id,
                    offset: 0,
                },
                focus: selection::DocPoint {
                    block_id: last_id,
                    offset: last_len,
                },
            },
        ));
        tx.blur();
        true
    }

    pub(crate) fn clear_layout_caches(&mut self) {
        self.block_rects.clear();
        self.rich_field_doc_rects.clear();
        self.table_cell_doc_rects.clear();
        self.table_body_windows.clear();
        self.block_doc_y.clear();
        self.last_prune_canvas_y = None;
    }

    pub(crate) fn prune_offscreen_layout_caches(&mut self, viewport_h: f32) {
        const PRUNE_CACHE_THRESHOLD: usize = 128;
        const PRUNE_MIN_MARGIN: f32 = 1000.0;
        const PRUNE_SCROLL_HYSTERESIS_FACTOR: f32 = 0.5;

        if !self.canvas_y.is_finite() {
            return;
        }
        if self.block_rects.len() <= PRUNE_CACHE_THRESHOLD
            && self.rich_field_doc_rects.len() <= PRUNE_CACHE_THRESHOLD
            && self.table_cell_doc_rects.len() <= PRUNE_CACHE_THRESHOLD
        {
            return;
        }
        let viewport_h = if viewport_h.is_finite() && viewport_h > 0.0 {
            viewport_h
        } else {
            crate::app::DEFAULT_WINDOW_HEIGHT
        };
        let min_scroll_step = viewport_h * PRUNE_SCROLL_HYSTERESIS_FACTOR;
        if let Some(last_y) = self.last_prune_canvas_y
            && (self.canvas_y - last_y).abs() < min_scroll_step
        {
            return;
        }
        self.last_prune_canvas_y = Some(self.canvas_y);

        let margin = viewport_h.max(PRUNE_MIN_MARGIN);
        let min_y = -margin;
        let max_y = viewport_h + margin;
        let canvas_y = self.canvas_y;

        let pinned_focused = self.focused_block;
        let pinned_selection_drag = self.selection_drag.map(|drag| match drag {
            selection::SelectionDrag::Rich { anchor, .. } => anchor.block_id,
            selection::SelectionDrag::TableCell { block_id, .. }
            | selection::SelectionDrag::AtomicBlock { block_id, .. } => block_id,
        });
        let pinned_block_drag = self
            .block_drag
            .as_ref()
            .and_then(|drag| self.blocks.id_at(drag.from));
        let is_pinned = |block_id: u64| {
            pinned_focused == Some(block_id)
                || pinned_selection_drag == Some(block_id)
                || pinned_block_drag == Some(block_id)
        };

        let block_doc_y = &self.block_doc_y;
        let rich_field_doc_rects = &self.rich_field_doc_rects;
        self.block_rects.retain(|&block_id, r| {
            if is_pinned(block_id) {
                return true;
            }
            let (top, height) = if let Some(doc_y) = block_doc_y.get(&block_id) {
                (*doc_y + canvas_y, r[3])
            } else if let Some(rich_r) = rich_field_doc_rects.get(&block_id) {
                (rich_r[1] + canvas_y, rich_r[3])
            } else {
                (r[1], r[3])
            };
            let bottom = top + height.max(0.0);
            bottom >= min_y && top <= max_y
        });

        self.rich_field_doc_rects.retain(|&block_id, r| {
            if is_pinned(block_id) {
                return true;
            }
            let top = r[1] + canvas_y;
            let bottom = top + r[3].max(0.0);
            bottom >= min_y && top <= max_y
        });

        let block_rects = &self.block_rects;
        self.table_cell_doc_rects.retain(|&block_id, table_rects| {
            if is_pinned(block_id) || block_rects.contains_key(&block_id) {
                return true;
            }
            table_rects
                .rows
                .entries
                .iter()
                .flatten()
                .any(|&[y_doc, h]| {
                    let top = y_doc + canvas_y;
                    let bottom = top + h.max(0.0);
                    bottom >= min_y && top <= max_y
                })
        });
        let table_cell_doc_rects = &self.table_cell_doc_rects;
        self.table_body_windows.retain(|&block_id, _| {
            is_pinned(block_id)
                || block_rects.contains_key(&block_id)
                || table_cell_doc_rects.contains_key(&block_id)
        });
    }

    pub(crate) fn evict_block_layout_cache(&mut self, block_id: u64) {
        self.block_rects.remove(&block_id);
        self.rich_field_doc_rects.remove(&block_id);
        self.table_cell_doc_rects.remove(&block_id);
        self.table_body_windows.remove(&block_id);
        self.block_doc_y.remove(&block_id);
    }

    pub(crate) fn selection_block_span(
        &self,
        sel: selection::PreviewSelection,
    ) -> Option<(usize, usize)> {
        match sel {
            selection::PreviewSelection::Blocks(b) => {
                let ((start_idx, _), (end_idx, _)) = b.ordered(&self.blocks)?;
                Some((start_idx, end_idx + 1))
            }
            selection::PreviewSelection::TableCells(cell_sel) => {
                let idx = self.blocks.position_by_id(cell_sel.block_id)?;
                Some((idx, idx + 1))
            }
        }
    }

    pub(crate) fn delete_selection(&mut self, tx: &mut Tx) -> Option<(u64, usize)> {
        let sel = self.selection?;
        let (span_start, span_end) = self.selection_block_span(sel)?;
        let old_len = self.blocks.len();
        let tok = self.begin_splice_history(span_start, span_end);
        let target = self.delete_selection_inner(tx);
        let removed_span = span_end - span_start;
        let after_count = self.blocks.len() + removed_span - old_len;
        self.finish_splice_history(tok, span_start + after_count);
        target
    }

    pub(crate) fn delete_selection_inner(&mut self, tx: &mut Tx) -> Option<(u64, usize)> {
        let sel = self.selection.take()?;
        self.selection_drag = None;
        let block_sel = match sel {
            selection::PreviewSelection::Blocks(b) => b,
            selection::PreviewSelection::TableCells(cell_sel) => {
                let idx = self.blocks.position_by_id(cell_sel.block_id)?;
                let whole_table = self
                    .blocks
                    .with_block(idx, self.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => cell_sel.is_whole_table(table),
                        _ => false,
                    })
                    .unwrap_or(false);
                if whole_table {
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id: cell_sel.block_id,
                            offset: 1,
                        },
                        focus: selection::DocPoint {
                            block_id: cell_sel.block_id,
                            offset: 1,
                        },
                    }
                } else {
                    let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();
                    self.clear_editor_focus();
                    let focused = if let Some(EditorBlock::Table { table, .. }) =
                        self.blocks.materialize_by_id_mut(cell_sel.block_id)
                    {
                        for r in min_r..=max_r {
                            for c in min_c..=max_c {
                                if let Some(cell) = table.cell_mut(r, c) {
                                    *cell = table::new_cell_edit("", false);
                                    table.mark_cell_dirty(r, c);
                                }
                            }
                        }
                        table.focus_cell_at(cell_sel.block_id, min_r, min_c, 0);
                        true
                    } else {
                        false
                    };
                    if focused {
                        self.focused_block = Some(cell_sel.block_id);
                        self.bump_block_rev(cell_sel.block_id);
                        self.refresh_block_metadata();
                        self.mark_blocks_modified();
                        tx.focus(table::cell_key(cell_sel.block_id, min_r, min_c), false);
                    }
                    return None;
                }
            }
        };
        let ((start_idx, start_pt), (end_idx, end_pt)) = block_sel.ordered(&self.blocks)?;
        let mut focus_target: Option<(u64, usize)> = None;

        if start_idx == end_idx {
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(start_idx) {
                let len = edit.text.len();
                let sa = edit.text.floor_char_boundary(start_pt.offset);
                let sb = edit.text.floor_char_boundary(end_pt.offset);
                if sa < sb {
                    let mut merged = selection::slice_rich_edit(edit, 0, sa);
                    let suffix = selection::slice_rich_edit(edit, sb, len);
                    let join_pos = merge_rich_edits(&mut merged, &suffix);
                    *edit = merged;
                    self.focus_rich_block(start_pt.block_id, Some(join_pos));
                    self.bump_block_rev(start_pt.block_id);
                    self.mark_blocks_modified();
                    tx.focus(format!("rich-block-{}", start_pt.block_id), false);
                    return Some((start_pt.block_id, join_pos));
                }
                self.focus_rich_block(start_pt.block_id, Some(sa));
                tx.focus(format!("rich-block-{}", start_pt.block_id), false);
                return Some((start_pt.block_id, sa));
            }
            if let Some(removed_id) = self.blocks.remove_block(start_idx) {
                self.cleanup_removed_block(removed_id);
            }
            if self.blocks.is_empty() {
                let id = self.alloc_block_id();
                self.blocks.insert_block(
                    0,
                    EditorBlock::Rich {
                        id,
                        kind: RichBlockKind::Paragraph,
                        edit: new_rich_edit("", Vec::new()),
                    },
                );
                self.focus_rich_block(id, Some(0));
                tx.focus(format!("rich-block-{id}"), false);
                focus_target = Some((id, 0));
            } else {
                self.clear_editor_focus();
                tx.blur();
            }
            self.clear_layout_caches();
            self.refresh_block_metadata();
            self.mark_blocks_modified();
            return focus_target;
        }

        let start_prefix = self
            .blocks
            .with_block(start_idx, self.focused_block, |b| {
                b.rich_edit().map(|edit| {
                    let sa = edit.text.floor_char_boundary(start_pt.offset);
                    (start_pt.block_id, selection::slice_rich_edit(edit, 0, sa))
                })
            })
            .flatten();
        let end_suffix = self
            .blocks
            .with_block(end_idx, self.focused_block, |b| {
                b.rich_edit().map(|edit| {
                    let sb = edit.text.floor_char_boundary(end_pt.offset);
                    (
                        end_pt.block_id,
                        selection::slice_rich_edit(edit, sb, edit.text.len()),
                    )
                })
            })
            .flatten();
        let remove_end = (start_prefix.is_some() && end_suffix.is_some())
            || (!self.blocks.is_rich_at(end_idx)
                && block_sel.covers_non_rich(&self.blocks, end_idx));
        let lo = if start_prefix.is_some() {
            start_idx + 1
        } else {
            start_idx
        };
        let hi = if remove_end { end_idx } else { end_idx - 1 };
        if lo <= hi {
            let removed_ids = self.blocks.splice_blocks(lo, hi - lo + 1, Vec::new());
            self.cleanup_removed_blocks(&removed_ids);
        }

        if let Some((start_id, mut merged)) = start_prefix {
            let join_pos = if let Some((_, suffix)) = end_suffix {
                merge_rich_edits(&mut merged, &suffix)
            } else {
                merged.text.len()
            };
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(start_idx) {
                *edit = merged;
            }
            self.focus_rich_block(start_id, Some(join_pos));
            self.bump_block_rev(start_id);
            tx.focus(format!("rich-block-{start_id}"), false);
            focus_target = Some((start_id, join_pos));
        } else if let Some((end_id, suffix)) = end_suffix {
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_by_id_mut(end_id)
            {
                *edit = suffix;
            }
            self.focus_rich_block(end_id, Some(0));
            self.bump_block_rev(end_id);
            tx.focus(format!("rich-block-{end_id}"), false);
            focus_target = Some((end_id, 0));
        } else if self.blocks.is_empty() {
            let id = self.alloc_block_id();
            self.blocks.insert_block(
                0,
                EditorBlock::Rich {
                    id,
                    kind: RichBlockKind::Paragraph,
                    edit: new_rich_edit("", Vec::new()),
                },
            );
            self.focus_rich_block(id, Some(0));
            tx.focus(format!("rich-block-{id}"), false);
            focus_target = Some((id, 0));
        } else {
            self.clear_editor_focus();
            tx.blur();
        }

        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        focus_target
    }

    pub(crate) fn wrap_single_block_selection(&mut self, open: char, tx: &mut Tx) -> bool {
        if crate::format::closing_delimiter_for(open).is_none() {
            return false;
        }
        let Some(selection::PreviewSelection::Blocks(sel)) = self.selection else {
            return false;
        };
        if sel.anchor.block_id != sel.focus.block_id {
            return false;
        }
        let block_id = sel.anchor.block_id;
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return false;
        };
        let range = self
            .blocks
            .with_block(idx, self.focused_block, |b| {
                let edit = b.rich_edit()?;
                if edit.is_composing() {
                    return None;
                }
                let len = edit.text.len();
                let anchor = edit.text.floor_char_boundary(sel.anchor.offset.min(len));
                let focus = edit.text.floor_char_boundary(sel.focus.offset.min(len));
                (anchor != focus).then_some((anchor, focus))
            })
            .flatten();
        let Some((anchor, focus)) = range else {
            return false;
        };

        let snap = self.snapshot_block_for_history(block_id);
        self.focus_rich_block(block_id, None);
        let wrapped = if let Some(EditorBlock::Rich { edit, .. }) =
            self.blocks.materialize_by_id_mut(block_id)
        {
            edit.set_selection(anchor, focus);
            crate::format::apply_auto_pair_text(edit, open)
                == crate::format::AutoPairOutcome::WrappedSelection
        } else {
            false
        };
        if !wrapped {
            return false;
        }
        self.bump_block_rev(block_id);
        self.refresh_single_block_metadata(block_id);
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        tx.focus(format!("rich-block-{block_id}"), false);
        true
    }

    pub(crate) fn replace_selection_with_text(&mut self, inserted: &str, tx: &mut Tx) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        let Some((span_start, span_end)) = self.selection_block_span(sel) else {
            return false;
        };
        let old_len = self.blocks.len();
        let tok = self.begin_splice_history(span_start, span_end);
        let normalized = inserted.replace("\r\n", "\n").replace('\r', "\n");
        if let selection::PreviewSelection::TableCells(cell_sel) = sel {
            let whole = self
                .blocks
                .position_by_id(cell_sel.block_id)
                .and_then(|idx| {
                    self.blocks
                        .with_block(idx, self.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => cell_sel.is_whole_table(table),
                            _ => false,
                        })
                })
                .unwrap_or(false);
            if !whole {
                let ((min_r, min_c), _) = cell_sel.bounds();
                self.delete_selection_inner(tx);
                if !normalized.is_empty() {
                    if let Some(EditorBlock::Table { table, .. }) =
                        self.blocks.materialize_by_id_mut(cell_sel.block_id)
                        && let Some(cell) = table.cell_mut(min_r, min_c)
                    {
                        cell.set_caret(0);
                        cell.insert(&normalized.replace('\n', " "));
                        cell.focused = true;
                        table.mark_cell_dirty(min_r, min_c);
                    }
                    self.bump_block_rev(cell_sel.block_id);
                    self.refresh_block_metadata();
                    self.mark_blocks_modified();
                    tx.focus(table::cell_key(cell_sel.block_id, min_r, min_c), false);
                }
                let removed_span = span_end - span_start;
                let after_count = self.blocks.len() + removed_span - old_len;
                self.finish_splice_history(tok, span_start + after_count);
                return true;
            }
        }
        let target = self.delete_selection_inner(tx);
        if normalized.is_empty() {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        }
        let Some((target_id, at)) = target else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        if !normalized.contains('\n') {
            if let Some(EditorBlock::Rich { edit, .. }) =
                self.blocks.materialize_by_id_mut(target_id)
            {
                let caret = edit.text.floor_char_boundary(at);
                edit.set_caret(caret);
                edit.insert(&normalized);
                edit.focused = true;
            }
            self.bump_block_rev(target_id);
            self.refresh_single_block_metadata(target_id);
            self.mark_blocks_modified();
            tx.focus(format!("rich-block-{target_id}"), false);
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        }
        let Some(idx) = self.blocks.position_by_id(target_id) else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        let Some((left, right)) = self
            .blocks
            .with_block(idx, self.focused_block, |b| {
                b.rich_edit().map(|e| split_rich_edit(e, at))
            })
            .flatten()
        else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        let mut lines = normalized.split('\n').collect::<Vec<_>>();
        let first_line = lines.remove(0);
        let last_line = lines.pop().unwrap_or("");
        if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(idx) {
            let mut first = left;
            let first_len = first.text.len();
            first.set_caret(first_len);
            first.insert(first_line);
            *edit = first;
        }
        self.bump_block_rev(target_id);
        let mut new_blocks = Vec::with_capacity(lines.len() + 1);
        for mid_line in lines {
            let new_id = self.alloc_block_id();
            new_blocks.push(EditorBlock::Rich {
                id: new_id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit(mid_line, Vec::new()),
            });
        }
        let end_id = self.alloc_block_id();
        let mut end_edit = new_rich_edit(last_line, Vec::new());
        merge_rich_edits(&mut end_edit, &right);
        let end_pos = last_line.len();
        end_edit.set_caret(end_pos);
        new_blocks.push(EditorBlock::Rich {
            id: end_id,
            kind: RichBlockKind::Paragraph,
            edit: end_edit,
        });
        self.blocks.splice_blocks(idx + 1, 0, new_blocks);
        self.focus_rich_block(end_id, Some(end_pos));
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        tx.focus(format!("rich-block-{end_id}"), false);
        let removed_span = span_end - span_start;
        let after_count = self.blocks.len() + removed_span - old_len;
        self.finish_splice_history(tok, span_start + after_count);
        true
    }

    pub(crate) fn replace_selection_with_clipboard(
        &mut self,
        content: &rune::ClipboardContent,
        doc_path: Option<&Path>,
        tx: &mut Tx,
    ) -> PreviewPasteOutcome {
        let Some(sel) = self.selection else {
            return PreviewPasteOutcome::NotHandled;
        };
        let Some((span_start, span_end)) = self.selection_block_span(sel) else {
            return PreviewPasteOutcome::NotHandled;
        };

        let img_files: Vec<String> = content
            .files()
            .iter()
            .filter(|p| crate::format::is_image_path(p))
            .map(|p| crate::format::markdown_image_for_path(p, doc_path))
            .collect();
        let raw_image = if img_files.is_empty() && content.text().trim().is_empty() {
            content.image().cloned()
        } else {
            None
        };
        let local_image_md = if img_files.is_empty() && raw_image.is_none() {
            crate::format::parse_local_image_text(content.text())
                .map(|p| crate::format::markdown_image_for_path(&p, doc_path))
        } else {
            None
        };

        let partial_table_sel = match sel {
            selection::PreviewSelection::TableCells(cell_sel) => {
                let whole = self
                    .blocks
                    .position_by_id(cell_sel.block_id)
                    .and_then(|idx| {
                        self.blocks
                            .with_block(idx, self.focused_block, |b| match b {
                                EditorBlock::Table { table, .. } => cell_sel.is_whole_table(table),
                                _ => false,
                            })
                    })
                    .unwrap_or(false);
                (!whole).then_some(cell_sel)
            }
            selection::PreviewSelection::Blocks(_) => None,
        };

        let old_len = self.blocks.len();
        let tok = self.begin_splice_history(span_start, span_end);

        if let Some(cell_sel) = partial_table_sel {
            let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();

            if let Some(image) = raw_image {
                self.delete_selection_inner(tx);
                let removed_span = span_end - span_start;
                let after_count = self.blocks.len() + removed_span - old_len;
                self.finish_splice_history(tok, span_start + after_count);
                return PreviewPasteOutcome::DeferredImageSave {
                    target: crate::app::ImageSaveTarget::TableCell {
                        block_id: cell_sel.block_id,
                        cell: (min_r, min_c),
                    },
                    insert_offset: 0,
                    doc_path: doc_path.map(Path::to_path_buf),
                    image,
                };
            }

            if !img_files.is_empty() || local_image_md.is_some() {
                let md = local_image_md.unwrap_or_else(|| img_files.join(" "));
                self.delete_selection_inner(tx);
                if let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(cell_sel.block_id)
                    && let Some(cell) = table.cell_mut(min_r, min_c)
                {
                    cell.set_caret(0);
                    cell.insert(&md);
                    cell.focused = true;
                    table.mark_cell_dirty(min_r, min_c);
                }
                self.bump_block_rev(cell_sel.block_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                tx.focus(table::cell_key(cell_sel.block_id, min_r, min_c), false);
                let removed_span = span_end - span_start;
                let after_count = self.blocks.len() + removed_span - old_len;
                self.finish_splice_history(tok, span_start + after_count);
                return PreviewPasteOutcome::Applied;
            }

            if let Some(grid) = crate::rich_paste::parse_clipboard_table_grid(content) {
                let grid_rows = grid.len();
                let grid_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
                if grid_rows > 0 && grid_cols > 0 {
                    self.selection = None;
                    self.clear_editor_focus();
                    let focus_key = if let Some(EditorBlock::Table { table, .. }) =
                        self.blocks.materialize_by_id_mut(cell_sel.block_id)
                    {
                        for r in min_r..=max_r {
                            for c in min_c..=max_c {
                                if let Some(cell) = table.cell_mut(r, c) {
                                    *cell = table::new_cell_edit("", false);
                                    table.mark_cell_dirty(r, c);
                                }
                            }
                        }
                        table.ensure_size(min_r + grid_rows, min_c + grid_cols);
                        for (dr, row) in grid.into_iter().enumerate() {
                            for (dc, mut new_cell) in row.into_iter().enumerate() {
                                new_cell.focused = false;
                                if let Some(dst) = table.cell_mut(min_r + dr, min_c + dc) {
                                    *dst = new_cell;
                                    table.mark_cell_dirty(min_r + dr, min_c + dc);
                                }
                            }
                        }
                        let end_r = min_r + grid_rows - 1;
                        let end_c = min_c + grid_cols - 1;
                        Some(table.focus_cell(cell_sel.block_id, end_r, end_c))
                    } else {
                        None
                    };
                    if let Some(key) = focus_key {
                        self.focused_block = Some(cell_sel.block_id);
                        self.bump_block_rev(cell_sel.block_id);
                        self.clear_layout_caches();
                        self.refresh_block_metadata();
                        self.mark_blocks_modified();
                        tx.focus(key, false);
                    }
                    let removed_span = span_end - span_start;
                    let after_count = self.blocks.len() + removed_span - old_len;
                    self.finish_splice_history(tok, span_start + after_count);
                    return PreviewPasteOutcome::Applied;
                }
            }

            self.delete_selection_inner(tx);
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return PreviewPasteOutcome::Applied;
        }

        // Blocks selection or whole-table TableCells selection.
        if let Some(image) = raw_image {
            let target = self.delete_selection_inner(tx);
            let (target_id, insert_offset) = if let Some((id, at)) = target {
                (id, at)
            } else {
                let id = self.alloc_block_id();
                let insert_at = span_start.min(self.blocks.len());
                self.blocks.insert_block(
                    insert_at,
                    EditorBlock::Rich {
                        id,
                        kind: RichBlockKind::Paragraph,
                        edit: new_rich_edit("", Vec::new()),
                    },
                );
                self.focus_rich_block(id, Some(0));
                self.clear_layout_caches();
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                tx.focus(format!("rich-block-{id}"), false);
                (id, 0)
            };
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return PreviewPasteOutcome::DeferredImageSave {
                target: crate::app::ImageSaveTarget::RichBlock {
                    block_id: target_id,
                },
                insert_offset,
                doc_path: doc_path.map(Path::to_path_buf),
                image,
            };
        }

        let mut pasted_blocks = if !img_files.is_empty() {
            BlockStore::from_markdown(img_files.join("\n\n"), &mut self.next_block_id).into_blocks()
        } else if let Some(md) = local_image_md {
            BlockStore::from_markdown(md, &mut self.next_block_id).into_blocks()
        } else {
            crate::rich_paste::parse_clipboard_blocks(content, &mut self.next_block_id)
        };

        if pasted_blocks.is_empty() {
            self.delete_selection_inner(tx);
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return PreviewPasteOutcome::Applied;
        }

        let block_sel = match sel {
            selection::PreviewSelection::Blocks(b) => b,
            selection::PreviewSelection::TableCells(c) => selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: c.block_id,
                    offset: 1,
                },
                focus: selection::DocPoint {
                    block_id: c.block_id,
                    offset: 1,
                },
            },
        };
        let Some(((start_idx, start_pt), (end_idx, end_pt))) = block_sel.ordered(&self.blocks)
        else {
            return PreviewPasteOutcome::NotHandled;
        };

        let start_rich = self
            .blocks
            .with_block(start_idx, self.focused_block, |b| match b {
                EditorBlock::Rich { kind, edit, .. } => {
                    let sa = edit
                        .text
                        .floor_char_boundary(start_pt.offset.min(edit.text.len()));
                    let prefix = selection::slice_rich_edit(edit, 0, sa);
                    let has_prefix = !prefix.text.is_empty();
                    Some((*kind, prefix, has_prefix))
                }
                _ => None,
            })
            .flatten();
        let end_rich = self
            .blocks
            .with_block(end_idx, self.focused_block, |b| match b {
                EditorBlock::Rich { kind, edit, .. } => {
                    let sb = edit
                        .text
                        .floor_char_boundary(end_pt.offset.min(edit.text.len()));
                    let suffix = selection::slice_rich_edit(edit, sb, edit.text.len());
                    let has_suffix = !suffix.text.is_empty();
                    Some((*kind, suffix, has_suffix))
                }
                _ => None,
            })
            .flatten();

        let (replace_lo, replace_hi) = if start_idx == end_idx {
            (start_idx, end_idx)
        } else {
            let lo = if start_rich.is_some() || block_sel.covers_non_rich(&self.blocks, start_idx) {
                start_idx
            } else {
                start_idx + 1
            };
            let hi = if end_rich.is_some() || block_sel.covers_non_rich(&self.blocks, end_idx) {
                end_idx
            } else {
                end_idx.saturating_sub(1)
            };
            (lo, hi)
        };

        let prefix = start_rich.and_then(|(k, e, has)| has.then_some((k, e)));
        let suffix = end_rich.and_then(|(k, e, has)| has.then_some((k, e)));

        let mut final_blocks: Vec<EditorBlock> = Vec::with_capacity(pasted_blocks.len() + 2);
        let focus_target: Option<(u64, usize)>;

        if pasted_blocks.len() == 1 && matches!(&pasted_blocks[0], EditorBlock::Rich { .. }) {
            let Some(EditorBlock::Rich {
                id: pasted_id,
                kind: pasted_kind,
                edit: pasted_edit,
            }) = pasted_blocks.pop()
            else {
                unreachable!()
            };
            let (merged_kind, mut merged_edit, caret) = match (prefix, suffix) {
                (None, None) => {
                    let caret = pasted_edit.text.len();
                    (pasted_kind, pasted_edit, caret)
                }
                (Some((pk, mut pe)), suf) => {
                    merge_rich_edits(&mut pe, &pasted_edit);
                    let caret = pe.text.len();
                    if let Some((_, se)) = suf {
                        merge_rich_edits(&mut pe, &se);
                    }
                    (pk, pe, caret)
                }
                (None, Some((sk, se))) => {
                    let kind = if pasted_kind != RichBlockKind::Paragraph {
                        pasted_kind
                    } else {
                        sk
                    };
                    let mut pe = pasted_edit;
                    let caret = pe.text.len();
                    merge_rich_edits(&mut pe, &se);
                    (kind, pe, caret)
                }
            };
            merged_edit.set_caret(caret);
            final_blocks.push(EditorBlock::Rich {
                id: pasted_id,
                kind: merged_kind,
                edit: merged_edit,
            });
            focus_target = Some((pasted_id, caret));
        } else {
            if let Some((start_kind, mut prefix_edit)) = prefix {
                if let Some(EditorBlock::Rich { kind, edit, .. }) = pasted_blocks.first_mut() {
                    merge_rich_edits(&mut prefix_edit, edit);
                    *kind = start_kind;
                    *edit = prefix_edit;
                } else {
                    final_blocks.push(EditorBlock::Rich {
                        id: self.alloc_block_id(),
                        kind: start_kind,
                        edit: prefix_edit,
                    });
                }
            }
            final_blocks.extend(pasted_blocks);
            if let Some((end_kind, suffix_edit)) = suffix {
                if let Some(EditorBlock::Rich { id, edit, .. }) = final_blocks.last_mut() {
                    let caret = edit.text.len();
                    merge_rich_edits(edit, &suffix_edit);
                    edit.set_caret(caret);
                    focus_target = Some((*id, caret));
                } else {
                    let suffix_id = self.alloc_block_id();
                    let mut se = suffix_edit;
                    se.set_caret(0);
                    final_blocks.push(EditorBlock::Rich {
                        id: suffix_id,
                        kind: end_kind,
                        edit: se,
                    });
                    focus_target = Some((suffix_id, 0));
                }
            } else if let Some(EditorBlock::Rich { id, edit, .. }) = final_blocks.last_mut() {
                let caret = edit.text.len();
                edit.set_caret(caret);
                focus_target = Some((*id, caret));
            } else {
                focus_target = None;
            }
        }

        self.selection = None;
        let remove_count = if replace_lo <= replace_hi {
            replace_hi - replace_lo + 1
        } else {
            0
        };
        let removed_ids = self
            .blocks
            .splice_blocks(replace_lo, remove_count, final_blocks);
        self.cleanup_removed_blocks(&removed_ids);

        if let Some((fid, caret)) = focus_target {
            self.focus_rich_block(fid, Some(caret));
            tx.focus(format!("rich-block-{fid}"), false);
        } else {
            self.clear_editor_focus();
            tx.blur();
        }

        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        let removed_span = span_end - span_start;
        let after_count = self.blocks.len() + removed_span - old_len;
        self.finish_splice_history(tok, span_start + after_count);
        PreviewPasteOutcome::Applied
    }

    pub(crate) fn extend_selection_vertical(&mut self, down: bool) -> bool {
        match self.selection {
            Some(selection::PreviewSelection::TableCells(mut cell_sel)) => {
                let Some(idx) = self.blocks.position_by_id(cell_sel.block_id) else {
                    return false;
                };
                let total_rows = self
                    .blocks
                    .with_block(idx, self.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.total_rows(),
                        _ => 0,
                    })
                    .unwrap_or(0);
                if down {
                    if cell_sel.focus.0 + 1 < total_rows {
                        cell_sel.focus.0 += 1;
                        self.selection = Some(selection::PreviewSelection::TableCells(cell_sel));
                        return true;
                    }
                    if idx + 1 < self.blocks.len()
                        && let Some(next_id) = self.blocks.id_at(idx + 1)
                    {
                        let next_off = self
                            .blocks
                            .with_block(idx + 1, self.focused_block, |b| {
                                b.rich_edit().map_or(1, |e| e.text.len())
                            })
                            .unwrap_or(1);
                        self.selection = Some(selection::PreviewSelection::Blocks(
                            selection::MultiBlockSelection {
                                anchor: selection::DocPoint {
                                    block_id: cell_sel.block_id,
                                    offset: 1,
                                },
                                focus: selection::DocPoint {
                                    block_id: next_id,
                                    offset: next_off,
                                },
                            },
                        ));
                    }
                    return true;
                }
                if cell_sel.focus.0 > 0 {
                    cell_sel.focus.0 -= 1;
                    self.selection = Some(selection::PreviewSelection::TableCells(cell_sel));
                    return true;
                }
                if idx > 0
                    && let Some(prev_id) = self.blocks.id_at(idx - 1)
                {
                    self.selection = Some(selection::PreviewSelection::Blocks(
                        selection::MultiBlockSelection {
                            anchor: selection::DocPoint {
                                block_id: cell_sel.block_id,
                                offset: 1,
                            },
                            focus: selection::DocPoint {
                                block_id: prev_id,
                                offset: 0,
                            },
                        },
                    ));
                }
                true
            }
            Some(selection::PreviewSelection::Blocks(mut sel)) => {
                let Some(cur_idx) = self.blocks.position_by_id(sel.focus.block_id) else {
                    return false;
                };
                let next_idx = if down {
                    if cur_idx + 1 >= self.blocks.len() {
                        return true;
                    }
                    cur_idx + 1
                } else {
                    if cur_idx == 0 {
                        return true;
                    }
                    cur_idx - 1
                };
                let Some(next_id) = self.blocks.id_at(next_idx) else {
                    return false;
                };
                let next_off = if down {
                    self.blocks
                        .with_block(next_idx, self.focused_block, |b| {
                            b.rich_edit().map_or(1, |e| e.text.len())
                        })
                        .unwrap_or(1)
                } else {
                    0
                };
                sel.focus = selection::DocPoint {
                    block_id: next_id,
                    offset: next_off,
                };
                self.selection = Some(selection::PreviewSelection::Blocks(sel));
                true
            }
            None => false,
        }
    }

    pub(crate) fn collapse_selection(&mut self, to_end: bool, tx: &mut Tx) -> bool {
        let Some(sel) = self.selection.take() else {
            return false;
        };
        self.selection_drag = None;
        match sel {
            selection::PreviewSelection::Blocks(b) => {
                if let Some(((start_idx, start_pt), (end_idx, end_pt))) = b.ordered(&self.blocks) {
                    let (idx, pt) = if to_end {
                        (end_idx, end_pt)
                    } else {
                        (start_idx, start_pt)
                    };
                    if self.blocks.is_rich_at(idx) {
                        self.focus_rich_block(pt.block_id, Some(pt.offset));
                        tx.focus(format!("rich-block-{}", pt.block_id), false);
                    }
                }
            }
            selection::PreviewSelection::TableCells(cell_sel) => {
                let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();
                let (r, c) = if to_end {
                    (max_r, max_c)
                } else {
                    (min_r, min_c)
                };
                self.clear_editor_focus();
                let focused = if let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(cell_sel.block_id)
                {
                    let caret = if to_end {
                        table.cell(r, c).map_or(0, |e| e.text.len())
                    } else {
                        0
                    };
                    table.focus_cell_at(cell_sel.block_id, r, c, caret);
                    true
                } else {
                    false
                };
                if focused {
                    self.focused_block = Some(cell_sel.block_id);
                    self.bump_block_rev(cell_sel.block_id);
                    tx.focus(table::cell_key(cell_sel.block_id, r, c), false);
                }
            }
        }
        true
    }

    pub(crate) fn insert_paragraph_at_inner(&mut self, index: usize, tx: &mut Tx) {
        self.block_menu = None;
        self.block_drag = None;
        self.code_lang_picker = None;
        let id = self.alloc_block_id();
        let mut edit = new_rich_edit("", Vec::new());
        edit.focused = true;
        let pos = index.min(self.blocks.len());
        self.blocks.insert_block(
            pos,
            EditorBlock::Rich {
                id,
                kind: RichBlockKind::Paragraph,
                edit,
            },
        );
        self.focus_rich_block(id, Some(0));
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        tx.focus(format!("rich-block-{id}"), false);
    }

    pub(crate) fn insert_paragraph_at(&mut self, index: usize, tx: &mut Tx) {
        let pos = index.min(self.blocks.len());
        let tok = self.begin_splice_history(pos, pos);
        self.insert_paragraph_at_inner(pos, tx);
        self.unfold_ancestors_of_block(pos);
        self.finish_splice_history(tok, pos + 1);
    }

    pub(crate) fn append_new_block(&mut self, tx: &mut Tx) {
        self.block_menu = None;
        self.block_drag = None;
        if let Some(target_id) = self.blocks.last_empty_paragraph_id() {
            self.unfold_ancestors_of_block_id(target_id);
            self.focus_rich_block(target_id, Some(0));
            tx.focus(format!("rich-block-{target_id}"), false);
            return;
        }
        let len = self.blocks.len();
        self.insert_paragraph_at(len, tx);
    }

    pub(crate) fn apply_slash_command(
        &mut self,
        block_id: u64,
        cmd: SlashCommand,
        lang: Language,
        tx: &mut Tx,
    ) {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        let tok = self.begin_splice_history(idx, idx + 1);
        self.slash_dismissed_block = None;
        self.slash_selected = 0;
        self.selection = None;
        self.selection_drag = None;

        match cmd {
            SlashCommand::CodeBlock => {
                let code_id = self.alloc_block_id();
                let mut edit = TextEdit::new("");
                edit.focused = true;
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Code {
                        id: code_id,
                        language: None,
                        fence: FenceKind::Fenced {
                            marker: '`',
                            len: 3,
                            info: String::new(),
                            indent: String::new(),
                        },
                        edit,
                    },
                );
                self.focused_block = Some(code_id);
                self.active_code_block = Some(code_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("code-editor-{code_id}/input"), false);
            }
            SlashCommand::Mermaid => {
                let code_id = self.alloc_block_id();
                let mut edit = TextEdit::new(mermaid::DEFAULT_MERMAID_TEMPLATE);
                let len = edit.text.len();
                edit.set_caret(len);
                edit.focused = true;
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Code {
                        id: code_id,
                        language: Some("mermaid".to_owned()),
                        fence: FenceKind::Fenced {
                            marker: '`',
                            len: 3,
                            info: "mermaid".to_owned(),
                            indent: String::new(),
                        },
                        edit,
                    },
                );
                self.focused_block = Some(code_id);
                self.active_code_block = Some(code_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("code-editor-{code_id}/input"), false);
            }
            SlashCommand::MathBlock => {
                let math_id = self.alloc_block_id();
                let mut edit = TextEdit::new(math::DEFAULT_MATH_TEMPLATE);
                let len = edit.text.len();
                edit.set_caret(len);
                edit.focused = true;
                self.blocks
                    .replace_block(idx, EditorBlock::MathBlock { id: math_id, edit });
                self.focused_block = Some(math_id);
                self.active_code_block = None;
                self.active_frontmatter_block = None;
                self.active_math_block = Some(math_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("math-editor-{math_id}/input"), false);
            }
            SlashCommand::Frontmatter => {
                // If the document already starts with YAML frontmatter, focus it and remove the slash trigger block if empty.
                if let Some(existing_id) = self.blocks.id_at(0)
                    && matches!(
                        self.blocks.with_block(0, self.focused_block, |b| matches!(
                            b,
                            EditorBlock::Frontmatter { .. }
                        )),
                        Some(true)
                    )
                {
                    if let Some(EditorBlock::Frontmatter { edit, .. }) =
                        self.blocks.materialize_by_id_mut(existing_id)
                    {
                        edit.focused = true;
                    }
                    self.collapsed_frontmatter.retain(|id| *id != existing_id);
                    self.focused_block = Some(existing_id);
                    self.active_code_block = None;
                    self.active_math_block = None;
                    self.active_frontmatter_block = Some(existing_id);
                    self.bump_block_rev(existing_id);
                    self.finish_splice_history(tok, idx + 1);
                    tx.focus(format!("frontmatter-editor-{existing_id}/input"), false);
                    return;
                }
                let fm_id = self.alloc_block_id();
                let mut edit = TextEdit::new(DEFAULT_FRONTMATTER_TEMPLATE);
                let len = edit.text.len();
                edit.set_caret(len);
                edit.focused = true;
                if idx == 0 {
                    self.blocks
                        .replace_block(0, EditorBlock::Frontmatter { id: fm_id, edit });
                    self.focused_block = Some(fm_id);
                    self.active_code_block = None;
                    self.active_math_block = None;
                    self.active_frontmatter_block = Some(fm_id);
                    self.refresh_block_metadata();
                    self.mark_blocks_modified();
                    self.finish_splice_history(tok, 1);
                } else {
                    // Replace the slash trigger with an empty paragraph and insert frontmatter at the top.
                    self.finish_splice_history(tok, idx + 1);
                    let top_tok = self.begin_splice_history(0, 0);
                    if let Some(EditorBlock::Rich { edit: r_edit, .. }) =
                        self.blocks.materialize_mut(idx)
                    {
                        *r_edit = new_rich_edit("", Vec::new());
                    }
                    self.blocks
                        .insert_block(0, EditorBlock::Frontmatter { id: fm_id, edit });
                    self.focused_block = Some(fm_id);
                    self.active_code_block = None;
                    self.active_math_block = None;
                    self.active_frontmatter_block = Some(fm_id);
                    self.refresh_block_metadata();
                    self.mark_blocks_modified();
                    self.finish_splice_history(top_tok, 1);
                }
                tx.focus(format!("frontmatter-editor-{fm_id}/input"), false);
            }
            SlashCommand::Rule => {
                let rule_id = self.alloc_block_id();
                self.blocks
                    .replace_block(idx, EditorBlock::Rule { id: rule_id });
                self.insert_paragraph_at_inner(idx + 1, tx);
                self.finish_splice_history(tok, idx + 2);
            }
            SlashCommand::Toc => {
                let toc_id = self.alloc_block_id();
                self.blocks
                    .replace_block(idx, EditorBlock::Toc { id: toc_id });
                self.insert_paragraph_at_inner(idx + 1, tx);
                self.finish_splice_history(tok, idx + 2);
            }
            SlashCommand::Table => {
                let table_id = self.alloc_block_id();
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Table {
                        id: table_id,
                        table: Box::new(TableEditState::default_new(lang)),
                    },
                );
                self.focused_block = Some(table_id);
                self.active_code_block = None;
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(table::cell_key(table_id, 0, 0), false);
            }
            _ => {
                let target_kind = match cmd {
                    SlashCommand::Heading1 => RichBlockKind::Heading(1),
                    SlashCommand::Heading2 => RichBlockKind::Heading(2),
                    SlashCommand::Heading3 => RichBlockKind::Heading(3),
                    SlashCommand::Paragraph => RichBlockKind::Paragraph,
                    SlashCommand::BulletList => RichBlockKind::Bullet {
                        level: 0,
                        heading: None,
                    },
                    SlashCommand::OrderedList => RichBlockKind::Numbered {
                        level: 0,
                        heading: None,
                    },
                    SlashCommand::TaskList => RichBlockKind::Task {
                        level: 0,
                        checked: false,
                    },
                    SlashCommand::Quote => RichBlockKind::Quote {
                        heading: None,
                        alert: None,
                        continuation: false,
                    },
                    SlashCommand::AlertNote => RichBlockKind::Quote {
                        heading: None,
                        alert: Some(crate::rich_md::AlertKind::Note),
                        continuation: false,
                    },
                    SlashCommand::AlertTip => RichBlockKind::Quote {
                        heading: None,
                        alert: Some(crate::rich_md::AlertKind::Tip),
                        continuation: false,
                    },
                    SlashCommand::AlertImportant => RichBlockKind::Quote {
                        heading: None,
                        alert: Some(crate::rich_md::AlertKind::Important),
                        continuation: false,
                    },
                    SlashCommand::AlertWarning => RichBlockKind::Quote {
                        heading: None,
                        alert: Some(crate::rich_md::AlertKind::Warning),
                        continuation: false,
                    },
                    SlashCommand::AlertCaution => RichBlockKind::Quote {
                        heading: None,
                        alert: Some(crate::rich_md::AlertKind::Caution),
                        continuation: false,
                    },
                    SlashCommand::CodeBlock
                    | SlashCommand::Mermaid
                    | SlashCommand::MathBlock
                    | SlashCommand::Frontmatter
                    | SlashCommand::Table
                    | SlashCommand::Rule
                    | SlashCommand::Toc => unreachable!(),
                };
                if let Some(EditorBlock::Rich { kind, edit, .. }) = self.blocks.materialize_mut(idx)
                {
                    *kind = target_kind;
                    *edit = new_rich_edit("", Vec::new());
                    edit.focused = true;
                }
                self.focus_rich_block(block_id, Some(0));
                self.bump_block_rev(block_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("rich-block-{block_id}"), false);
            }
        }
    }

    pub(crate) fn open_link_popover(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
        tx: &mut Tx,
    ) {
        let Some(edit) = rich_target_edit_mut(&mut self.blocks, block_id, table_cell) else {
            return;
        };
        let Some(range) = selection_range(edit) else {
            return;
        };
        let active_link = edit.active_link();
        let has_existing_link = active_link.is_some();
        let existing_raw = active_link.unwrap_or("");
        let (existing, is_wikilink) =
            if let Some(wiki) = crate::rich_md::decode_wikilink_url(existing_raw) {
                (wiki.to_owned(), true)
            } else {
                (existing_raw.to_owned(), false)
            };
        let mut url_edit = TextEdit::new(existing);
        url_edit.set_selection(0, url_edit.text.len());
        url_edit.focused = true;
        self.format_block_picker = false;
        self.link_popover = Some(LinkPopoverState::new_with_wikilink(
            block_id,
            table_cell,
            range,
            url_edit,
            has_existing_link,
            is_wikilink,
        ));
        tx.focus("link-url-input", true);
    }

    pub(crate) fn apply_link_popover(&mut self, tx: &mut Tx) {
        let Some(lp) = self.link_popover.take() else {
            return;
        };
        let snap = self.snapshot_block_for_history(lp.block_id);
        let url = lp.effective_url();
        if let Some(edit) = rich_target_edit_mut(&mut self.blocks, lp.block_id, lp.table_cell) {
            let lo = lp.range.start.min(edit.text.len());
            let hi = lp.range.end.min(edit.text.len());
            edit.set_selection(lo, hi);
            if url.is_empty() {
                edit.set_link(None);
            } else {
                edit.set_link(Some(&url));
            }
            edit.set_caret(hi);
            edit.focused = true;
        }
        self.bump_block_rev(lp.block_id);
        self.refresh_single_block_metadata(lp.block_id);
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        let key = crate::format::target_widget_key(&self.blocks, lp.block_id, lp.table_cell);
        tx.focus(key, false);
    }

    pub(crate) fn jump_to_heading_text(&mut self, heading: &str, tx: &mut Tx) {
        let needle = heading.trim().to_lowercase();
        if needle.is_empty() {
            return;
        }
        if self.mode.uses_source_buffer() {
            self.refresh_source_headings_if_dirty();
        }
        let found = self
            .cached_headings
            .iter()
            .find(|h| h.text.trim().to_lowercase() == needle)
            .or_else(|| {
                self.cached_headings.iter().find(|h| {
                    let slug = h.text.trim().to_lowercase().replace(' ', "-");
                    slug == needle
                })
            })
            .cloned();
        let Some(h) = found else {
            return;
        };
        self.active_heading = Some(h.key.clone());
        match self.mode {
            DocumentMode::Source => {
                self.jump_to_source_offset(h.offset, tx);
            }
            DocumentMode::Split => {
                let now = tx.clock();
                self.lock_split_scroll(ScrollOrigin::Source, now);
                self.source_scroll_y = self.source_scroll_y_for_offset(h.offset);
                self.jump_to_source_offset(h.offset, tx);
                self.unfold_ancestors_of_block(h.block_index);
                tx.scroll_key_to(h.key, 24.0);
            }
            DocumentMode::Preview => {
                self.unfold_ancestors_of_block(h.block_index);
                tx.scroll_key_to(h.key, 24.0);
            }
        }
    }

    pub(crate) fn jump_to_backlink_offset(&mut self, byte_offset: usize, tx: &mut Tx) {
        if self.mode == DocumentMode::Split {
            self.refresh_source_headings_if_dirty();
        }
        match self.mode {
            DocumentMode::Source => {
                self.jump_to_source_offset(byte_offset, tx);
            }
            DocumentMode::Split => {
                let now = tx.clock();
                self.lock_split_scroll(ScrollOrigin::Source, now);
                self.source_scroll_y = self.source_scroll_y_for_offset(byte_offset);
                self.jump_to_source_offset(byte_offset, tx);
                if let Some((idx, _, _)) = self.blocks.map_source_offset_to_block(byte_offset) {
                    self.unfold_ancestors_of_block(idx);
                    if let Some(key) = self.cached_row_keys.get(idx).cloned() {
                        tx.scroll_key_to(key, 48.0);
                    }
                }
            }
            DocumentMode::Preview => {
                if let Some((idx, _, _)) = self.blocks.map_source_offset_to_block(byte_offset) {
                    self.unfold_ancestors_of_block(idx);
                    if let Some(key) = self.cached_row_keys.get(idx).cloned() {
                        tx.scroll_key_to(key, 48.0);
                    }
                }
            }
        }
    }

    pub(crate) fn apply_wikilink_completion(
        &mut self,
        block_id: Option<u64>,
        trigger_start: usize,
        caret: usize,
        target: &str,
        tx: &mut Tx,
    ) {
        self.wikilink_dismissed = None;
        self.wikilink_selected = 0;
        match (self.mode, block_id) {
            (DocumentMode::Preview, Some(bid)) => {
                let snap = self.snapshot_block_for_history(bid);
                if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_by_id_mut(bid)
                {
                    let start = edit.text.floor_char_boundary(trigger_start);
                    let mut end = edit.text.floor_char_boundary(caret);
                    let trailing = &edit.text[end..];
                    if trailing.starts_with("]]") {
                        end += 2;
                    } else if trailing.starts_with(']') {
                        end += 1;
                    }
                    edit.set_selection(start, end);
                    edit.insert(target);
                    let link_end = start + target.len();
                    edit.set_selection(start, link_end);
                    let encoded = crate::rich_md::encode_wikilink_url(target);
                    edit.set_link(Some(&encoded));
                    edit.set_caret(link_end);
                    edit.focused = true;
                }
                self.bump_block_rev(bid);
                self.refresh_single_block_metadata(bid);
                self.mark_blocks_modified();
                self.record_block_history(snap, false);
                tx.focus(format!("rich-block-{bid}"), false);
            }
            (DocumentMode::Source, None) => {
                self.ensure_source_snapshot();
                let start = self.edit.text.floor_char_boundary(trigger_start);
                let mut end = self.edit.text.floor_char_boundary(caret);
                let trailing = &self.edit.text[end..];
                if trailing.starts_with("]]") {
                    end += 2;
                } else if trailing.starts_with(']') {
                    end += 1;
                }
                let replacement = format!("[[{target}]]");
                self.edit.set_selection(start, end);
                self.edit.insert(&replacement);
                let after = start + replacement.len();
                self.edit.set_caret(after);
                self.edit.focused = true;
                self.commit_source_snapshot_with_coalesce_and_tx(false, tx);
            }
            _ => {}
        }
    }

    pub(crate) fn remove_link_popover(&mut self, tx: &mut Tx) {
        let Some(lp) = self.link_popover.take() else {
            return;
        };
        let snap = self.snapshot_block_for_history(lp.block_id);
        if let Some(edit) = rich_target_edit_mut(&mut self.blocks, lp.block_id, lp.table_cell) {
            let lo = lp.range.start.min(edit.text.len());
            let hi = lp.range.end.min(edit.text.len());
            edit.set_selection(lo, hi);
            edit.set_link(None);
            edit.set_caret(hi);
            edit.focused = true;
        }
        self.bump_block_rev(lp.block_id);
        self.refresh_single_block_metadata(lp.block_id);
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        let key = crate::format::target_widget_key(&self.blocks, lp.block_id, lp.table_cell);
        tx.focus(key, false);
    }

    pub(crate) fn move_block_slot(&mut self, from: usize, target_slot: usize) -> bool {
        let len = self.blocks.len();
        if from >= len || target_slot > len {
            return false;
        }
        if let Some(from_id) = self.blocks.id_at(from)
            && self.folded_blocks.contains(&from_id)
            && let Some(fold_range) = self.blocks.fold_range_at(from)
            && !fold_range.is_empty()
        {
            let subtree_end = fold_range.end;
            if target_slot >= from && target_slot <= subtree_end {
                return false;
            }
            let count = subtree_end - from;
            let range_start = from.min(target_slot);
            let range_end = subtree_end.max(target_slot);
            let tok = self.begin_splice_history(range_start, range_end);
            let mut snapshots = self.blocks.snapshot_slot_range(range_start..range_end);
            if target_slot > from {
                snapshots.rotate_left(count);
            } else {
                snapshots.rotate_right(count);
            }
            self.blocks
                .splice_slots(range_start, range_end - range_start, snapshots);
            self.selection = None;
            self.selection_drag = None;
            self.clear_layout_caches();
            self.refresh_block_metadata();
            self.mark_blocks_modified();
            self.pending_edit_snapshot = None;
            self.finish_splice_history(tok, range_end);
            return true;
        }
        if target_slot == from || target_slot == from + 1 {
            return false;
        }
        let dest = if target_slot > from {
            target_slot - 1
        } else {
            target_slot
        };
        let before_rev = self.edit_rev;
        let before_focus = self.current_focus_anchor();
        self.blocks.move_block(from, dest);
        self.selection = None;
        self.selection_drag = None;
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::MoveBlock { from, to: dest },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: None,
            timestamp_ms: now_ms(),
        });
        true
    }

    pub(crate) fn duplicate_editor_block(&mut self, index: usize) -> bool {
        if index >= self.blocks.len() {
            return false;
        }
        let tok = self.begin_splice_history(index + 1, index + 1);
        let new_id = self.alloc_block_id();
        if !self.blocks.duplicate_block(index, new_id) {
            return false;
        }
        self.selection = None;
        self.selection_drag = None;
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.finish_splice_history(tok, index + 2);
        true
    }

    pub(crate) fn delete_editor_block(&mut self, index: usize) -> bool {
        let tok = self.begin_splice_history(index, index + 1);
        let Some(removed_id) = self.blocks.remove_block(index) else {
            return false;
        };
        self.selection = None;
        self.selection_drag = None;
        self.cleanup_removed_block(removed_id);
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.finish_splice_history(tok, index);
        true
    }

    pub(crate) fn find_replace_open(&self) -> bool {
        self.find_replace.open
    }

    pub(crate) fn find_replace_input_focused(&self) -> bool {
        self.find_replace.has_input_focus()
    }

    pub(crate) fn selected_single_line_text(&self) -> Option<String> {
        let candidate: Option<String> = match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                let s = self.edit.selected();
                (!s.is_empty()).then(|| s.to_owned())
            }
            DocumentMode::Preview => {
                if let Some(fid) = self.focused_block {
                    self.blocks
                        .with_block_by_id(fid, self.focused_block, |b| match b {
                            EditorBlock::Rich { edit, .. }
                            | EditorBlock::Code { edit, .. }
                            | EditorBlock::Frontmatter { edit, .. }
                            | EditorBlock::MathBlock { edit, .. }
                            | EditorBlock::FootnoteDef { edit, .. } => {
                                let s = edit.selected();
                                (!s.is_empty()).then(|| s.to_owned())
                            }
                            EditorBlock::Table { table, .. } => {
                                let (r, c) = table.active_cell;
                                table.cell(r, c).and_then(|cell| {
                                    let s = cell.selected();
                                    (!s.is_empty()).then(|| s.to_owned())
                                })
                            }
                            EditorBlock::Rule { .. }
                            | EditorBlock::Toc { .. }
                            | EditorBlock::Html { .. }
                            | EditorBlock::Image { .. } => None,
                        })
                        .flatten()
                } else if let Some(selection::PreviewSelection::Blocks(sel)) = self.selection
                    && sel.anchor.block_id == sel.focus.block_id
                {
                    let lo = sel.anchor.offset.min(sel.focus.offset);
                    let hi = sel.anchor.offset.max(sel.focus.offset);
                    self.blocks
                        .with_block_by_id(sel.anchor.block_id, self.focused_block, |b| match b {
                            EditorBlock::Rich { edit, .. } => {
                                let a = edit.text.floor_char_boundary(lo);
                                let b = edit.text.floor_char_boundary(hi);
                                (a < b).then(|| edit.text[a..b].to_owned())
                            }
                            _ => None,
                        })
                        .flatten()
                } else {
                    None
                }
            }
        };
        candidate.filter(|s| !s.is_empty() && !s.contains(['\n', '\r']) && s.chars().count() <= 200)
    }

    pub(crate) fn open_find_replace(&mut self, replace: bool, tx: &mut Tx) {
        let prefill = if !self.find_replace.has_input_focus() {
            self.selected_single_line_text()
        } else {
            None
        };
        self.selection = None;
        self.selection_drag = None;
        self.clear_editor_focus();
        self.edit.focused = false;
        self.find_replace.open = true;
        if replace {
            self.find_replace.replace_open = true;
        }
        if let Some(sel) = prefill {
            self.find_replace.query = TextEdit::new(sel);
        }
        self.refresh_find_matches();

        let focus_replace = replace && !self.find_replace.query.text.is_empty();
        if focus_replace {
            self.find_replace.query.focused = false;
            self.find_replace.replacement.focused = true;
            let len = self.find_replace.replacement.text.len();
            self.find_replace.replacement.set_selection(0, len);
            tx.focus("replace-input", false);
        } else {
            self.find_replace.replacement.focused = false;
            self.find_replace.query.focused = true;
            let len = self.find_replace.query.text.len();
            self.find_replace.query.set_selection(0, len);
            tx.focus("find-input", false);
        }
        self.scroll_to_current_find_match(tx);
    }

    pub(crate) fn close_find_replace(&mut self, tx: &mut Tx) {
        self.find_replace.open = false;
        self.find_replace.query.focused = false;
        self.find_replace.replacement.focused = false;
        self.find_replace.clear_matches();
        self.blocks.clear_search_cache();
        self.find_replace.bump_rev();
        if self.mode.uses_source_buffer() {
            tx.focus("source-editor", false);
        }
    }

    pub(crate) fn sync_find_matches(&mut self) {
        if self.find_replace.open {
            self.refresh_find_matches();
        }
    }

    pub(crate) fn sync_find_matches_for_block(&mut self, block_id: u64) {
        if self.find_replace.open {
            self.refresh_find_matches_for_block(block_id);
        }
    }

    pub(crate) fn sync_find_matches_for_blocks(&mut self, block_indices: &[usize]) {
        if self.find_replace.open {
            self.refresh_find_matches_for_blocks(block_indices);
        }
    }

    pub(crate) fn sync_find_matches_for_source_delta(
        &mut self,
        start: usize,
        old_len: usize,
        new_len: usize,
    ) {
        if self.find_replace.open {
            self.refresh_find_matches_for_source_delta(start, old_len, new_len);
        }
    }

    #[cfg(test)]
    pub(crate) fn full_find_scan_count(&self) -> usize {
        self.full_find_scan_count
    }

    #[cfg(test)]
    pub(crate) fn incremental_source_find_scan_count(&self) -> usize {
        self.incremental_source_find_scan_count
    }

    #[cfg(test)]
    pub(crate) fn reset_find_scan_counts(&mut self) {
        self.full_find_scan_count = 0;
        self.incremental_source_find_scan_count = 0;
        self.find_replace.reset_prepared_query_build_count();
    }

    pub(crate) fn refresh_find_matches(&mut self) {
        self.find_replace.clear_replace_feedback();
        #[cfg(test)]
        {
            self.full_find_scan_count += 1;
        }
        let prepared = self.find_replace.ensure_prepared_query();
        let mut matches = Vec::new();
        if !prepared.is_empty() {
            match self.mode {
                DocumentMode::Source | DocumentMode::Split => {
                    for range in prepared.find_matches(&self.edit.text) {
                        matches.push(MatchLocation::Source { range });
                    }
                }
                DocumentMode::Preview => {
                    self.blocks.for_each_searchable_block(
                        |raw, allow_inline_fallback| {
                            prepared.raw_slice_might_match(raw, allow_inline_fallback)
                        },
                        |block_index, block| {
                            collect_block_matches(block_index, block, prepared, &mut matches);
                        },
                    );
                }
            }
        }
        self.find_replace.set_matches(matches);
        self.find_replace.bump_rev();
    }

    pub(crate) fn refresh_find_matches_for_source_delta(
        &mut self,
        start: usize,
        old_len: usize,
        new_len: usize,
    ) {
        self.find_replace.clear_replace_feedback();
        if !self.mode.uses_source_buffer() {
            self.refresh_find_matches();
            return;
        }
        if !self.find_replace.has_matching_cached_query() {
            self.refresh_find_matches();
            return;
        }
        if self
            .find_replace
            .matches
            .first()
            .is_some_and(|m| !matches!(m, MatchLocation::Source { .. }))
        {
            self.refresh_find_matches();
            return;
        }
        let Some(new_end) = start.checked_add(new_len) else {
            self.refresh_find_matches();
            return;
        };
        let text_len = self.edit.text.len();
        if new_end > text_len
            || !self.edit.text.is_char_boundary(start)
            || !self.edit.text.is_char_boundary(new_end)
        {
            self.refresh_find_matches();
            return;
        }

        let prepared = self.find_replace.ensure_prepared_query();
        if prepared.is_empty() {
            self.find_replace.matches.clear();
            self.find_replace.current = 0;
            self.find_replace.bump_rev();
            return;
        }
        if !prepared.supports_incremental_source_scan() {
            self.refresh_find_matches();
            return;
        }

        let bytes = self.edit.text.as_bytes();
        let window_start = bytes[..start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |nl| nl + 1);
        let window_end = bytes[new_end..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text_len, |rel| new_end + rel);
        if window_end - window_start > MAX_INCREMENTAL_SOURCE_WINDOW_BYTES {
            self.refresh_find_matches();
            return;
        }
        let Some(old_window_end) = (window_end - new_len).checked_add(old_len) else {
            self.refresh_find_matches();
            return;
        };
        let delta = new_len as isize - old_len as isize;
        let window_matches = prepared.find_matches(&self.edit.text[window_start..window_end]);
        #[cfg(test)]
        {
            self.incremental_source_find_scan_count += 1;
        }
        self.find_replace.splice_source_matches(
            window_start,
            old_window_end,
            delta,
            window_matches,
        );
        self.find_replace.bump_rev();
    }

    pub(crate) fn refresh_find_matches_for_block(&mut self, block_id: u64) {
        self.find_replace.clear_replace_feedback();
        if self.mode != DocumentMode::Preview {
            self.refresh_find_matches();
            return;
        }
        let Some(block_index) = self.blocks.position_by_id(block_id) else {
            self.refresh_find_matches();
            return;
        };
        if self
            .find_replace
            .matches
            .first()
            .is_some_and(|m| m.block_index().is_none())
        {
            self.refresh_find_matches();
            return;
        }
        let prepared = self.find_replace.ensure_prepared_query();
        if prepared.is_empty() {
            self.find_replace.clear_matches();
            self.find_replace.bump_rev();
            return;
        }

        let mut block_matches = Vec::new();
        self.blocks.visit_searchable_block(
            block_index,
            |raw, allow_inline_fallback| prepared.raw_slice_might_match(raw, allow_inline_fallback),
            |block| collect_block_matches(block_index, block, prepared, &mut block_matches),
        );

        self.find_replace
            .splice_block_matches(block_id, block_index, block_matches);
        self.find_replace.bump_rev();
    }

    pub(crate) fn refresh_find_matches_for_blocks(&mut self, block_indices: &[usize]) {
        self.find_replace.clear_replace_feedback();
        if self.mode != DocumentMode::Preview {
            self.refresh_find_matches();
            return;
        }
        if !self.find_replace.has_matching_cached_query() {
            self.refresh_find_matches();
            return;
        }
        if self
            .find_replace
            .matches
            .first()
            .is_some_and(|m| m.block_index().is_none())
        {
            self.refresh_find_matches();
            return;
        }
        if block_indices.iter().any(|&idx| idx >= self.blocks.len()) {
            self.refresh_find_matches();
            return;
        }
        let prepared = self.find_replace.ensure_prepared_query();
        if prepared.is_empty() {
            self.find_replace.clear_matches();
            self.find_replace.bump_rev();
            return;
        }
        if block_indices.is_empty() {
            self.find_replace.bump_rev();
            return;
        }

        let mut sorted_indices = block_indices.to_vec();
        sorted_indices.sort_unstable();
        sorted_indices.dedup();

        let mut updates = Vec::with_capacity(sorted_indices.len());
        for block_index in sorted_indices {
            let mut block_matches = Vec::new();
            self.blocks.visit_searchable_block(
                block_index,
                |raw, allow_inline_fallback| {
                    prepared.raw_slice_might_match(raw, allow_inline_fallback)
                },
                |block| collect_block_matches(block_index, block, prepared, &mut block_matches),
            );
            updates.push((block_index, block_matches));
        }

        self.find_replace.replace_blocks_matches(updates);
        self.find_replace.bump_rev();
    }

    pub(crate) fn scroll_to_current_find_match(&mut self, tx: &mut Tx) {
        if !self.find_replace.open {
            return;
        }
        let Some(loc) = self.find_replace.current_match().cloned() else {
            return;
        };
        let doc_scroll_key = self.document_scroll_key();
        match loc {
            MatchLocation::Source { .. } => {
                let editor_key = self.source_editor_key();
                let input_key = self.source_input_key();
                tx.scroll_center_highlight_in(editor_key, input_key, "find-active-match");
            }
            MatchLocation::Code {
                block_id,
                block_index,
                ..
            } => {
                self.unfold_ancestors_of_block(block_index);
                if !self.expanded_code.contains(&block_id) {
                    self.expanded_code.push(block_id);
                }
                if let Some(row_key) = self.cached_row_keys.get(block_index).cloned() {
                    let scoped = self.scoped_row_key(&row_key);
                    tx.scroll_center_highlight_in(doc_scroll_key, scoped, "find-active-match");
                }
            }
            MatchLocation::Frontmatter {
                block_id,
                block_index,
                ..
            } => {
                self.unfold_ancestors_of_block(block_index);
                self.collapsed_frontmatter.retain(|id| *id != block_id);
                if let Some(row_key) = self.cached_row_keys.get(block_index).cloned() {
                    let scoped = self.scoped_row_key(&row_key);
                    tx.scroll_center_in(doc_scroll_key, scoped);
                }
            }
            MatchLocation::MathBlock { block_index, .. }
            | MatchLocation::FootnoteDef { block_index, .. } => {
                self.unfold_ancestors_of_block(block_index);
                if let Some(row_key) = self.cached_row_keys.get(block_index).cloned() {
                    let scoped = self.scoped_row_key(&row_key);
                    tx.scroll_center_in(doc_scroll_key, scoped);
                }
            }
            MatchLocation::Rich { block_index, .. }
            | MatchLocation::TableCell { block_index, .. } => {
                self.unfold_ancestors_of_block(block_index);
                if let Some(row_key) = self.cached_row_keys.get(block_index).cloned() {
                    let scoped = self.scoped_row_key(&row_key);
                    tx.scroll_center_highlight_in(doc_scroll_key, scoped, "find-active-match");
                }
            }
            MatchLocation::Html { block_index, .. } => {
                self.unfold_ancestors_of_block(block_index);
                if let Some(row_key) = self.cached_row_keys.get(block_index).cloned() {
                    let scoped = self.scoped_row_key(&row_key);
                    tx.scroll_center_in(doc_scroll_key, scoped);
                }
            }
        }
    }

    pub(crate) fn scoped_key(&self, base: &str) -> String {
        match self.ui_pane_scope {
            Some((pane, tab_id)) => format!("{}-{tab_id}-{base}", pane.key_tag()),
            None => base.to_owned(),
        }
    }

    pub(crate) fn document_scroll_key(&self) -> String {
        self.scoped_key("document-scroll")
    }

    pub(crate) fn source_scroll_key(&self) -> String {
        self.scoped_key("source-scroll")
    }

    pub(crate) fn source_editor_key(&self) -> String {
        self.scoped_key("source-editor")
    }

    pub(crate) fn source_input_key(&self) -> String {
        self.scoped_key("input")
    }

    pub(crate) fn scoped_row_key(&self, row_key: &str) -> String {
        self.scoped_key(row_key)
    }

    pub(crate) fn find_next(&mut self, tx: &mut Tx) {
        self.find_replace.clear_replace_feedback();
        let len = self.find_replace.matches.len();
        if len == 0 {
            return;
        }
        self.find_replace.current = (self.find_replace.current + 1) % len;
        self.find_replace.bump_rev();
        self.scroll_to_current_find_match(tx);
    }

    pub(crate) fn find_prev(&mut self, tx: &mut Tx) {
        self.find_replace.clear_replace_feedback();
        let len = self.find_replace.matches.len();
        if len == 0 {
            return;
        }
        self.find_replace.current = if self.find_replace.current == 0 {
            len - 1
        } else {
            self.find_replace.current - 1
        };
        self.find_replace.bump_rev();
        self.scroll_to_current_find_match(tx);
    }

    pub(crate) fn replace_current_match(&mut self, tx: &mut Tx) -> bool {
        if !self.find_replace.open || self.find_replace.matches.is_empty() {
            return false;
        }
        let Some(loc) = self.find_replace.current_match().cloned() else {
            return false;
        };
        if self.find_replace.ensure_prepared_query().is_empty() {
            return false;
        }
        let replacement_template = self.find_replace.replacement.text.clone();
        let needs_regex_expansion =
            self.find_replace.use_regex && replacement_template.contains('$');

        match loc {
            MatchLocation::Source { range } => {
                if !self.mode.uses_source_buffer()
                    || range.end > self.edit.text.len()
                    || !self.edit.text.is_char_boundary(range.start)
                    || !self.edit.text.is_char_boundary(range.end)
                {
                    return false;
                }
                let replacement = if needs_regex_expansion {
                    self.find_replace
                        .cached_query()
                        .expect("cached_query must be populated")
                        .expand_replacement(&self.edit.text, range.clone(), &replacement_template)
                        .into_owned()
                } else {
                    replacement_template
                };
                let rep_len = replacement.len();
                if !self.replace_source_range(range.start..range.end, &replacement, false) {
                    return false;
                }
                self.schedule_split_preview_sync(Some(tx));
                let min_next = range.start + rep_len;
                let next_idx = self.find_replace.matches.partition_point(|m| match m {
                    MatchLocation::Source { range: r } => r.start < min_next,
                    _ => false,
                });
                self.find_replace.current = if next_idx < self.find_replace.matches.len() {
                    next_idx
                } else {
                    0
                };
                self.find_replace.bump_rev();
                self.scroll_to_current_find_match(tx);
                true
            }
            MatchLocation::Rich {
                block_id,
                block_index,
                range,
            }
            | MatchLocation::Code {
                block_id,
                block_index,
                range,
            }
            | MatchLocation::Frontmatter {
                block_id,
                block_index,
                range,
            }
            | MatchLocation::MathBlock {
                block_id,
                block_index,
                range,
            }
            | MatchLocation::FootnoteDef {
                block_id,
                block_index,
                range,
            }
            | MatchLocation::Html {
                block_id,
                block_index,
                range,
            } => {
                if self.mode != DocumentMode::Preview {
                    return false;
                }
                let snap = self.snapshot_block_for_history(block_id);
                let prepared = self
                    .find_replace
                    .cached_query()
                    .expect("cached_query must be populated");
                let Some(block) = self.blocks.materialize_by_id_mut(block_id) else {
                    return false;
                };
                let applied_len = match block {
                    EditorBlock::Rich { edit, .. }
                    | EditorBlock::Code { edit, .. }
                    | EditorBlock::Frontmatter { edit, .. }
                    | EditorBlock::MathBlock { edit, .. }
                    | EditorBlock::FootnoteDef { edit, .. } => {
                        if range.end <= edit.text.len()
                            && edit.text.is_char_boundary(range.start)
                            && edit.text.is_char_boundary(range.end)
                        {
                            let replacement = if needs_regex_expansion {
                                prepared.expand_replacement(
                                    &edit.text,
                                    range.clone(),
                                    &replacement_template,
                                )
                            } else {
                                std::borrow::Cow::Borrowed(replacement_template.as_str())
                            };
                            let len = replacement.len();
                            edit.set_selection(range.start, range.end);
                            edit.insert(&replacement);
                            Some(len)
                        } else {
                            None
                        }
                    }
                    EditorBlock::Html { raw, .. }
                        if range.end <= raw.len()
                            && raw.is_char_boundary(range.start)
                            && raw.is_char_boundary(range.end) =>
                    {
                        let replacement = if needs_regex_expansion {
                            prepared.expand_replacement(raw, range.clone(), &replacement_template)
                        } else {
                            std::borrow::Cow::Borrowed(replacement_template.as_str())
                        };
                        let len = replacement.len();
                        raw.replace_range(range.start..range.end, &replacement);
                        Some(len)
                    }
                    _ => None,
                };
                let Some(rep_len) = applied_len else {
                    return false;
                };
                self.bump_block_rev(block_id);
                self.refresh_single_block_metadata(block_id);
                self.mark_block_modified(block_id);
                self.record_block_history(snap, false);
                let min_next = range.start + rep_len;
                self.find_replace.current = self
                    .find_replace
                    .matches
                    .iter()
                    .position(|m| match m.block_index() {
                        Some(bi) if bi > block_index => true,
                        Some(bi) if bi == block_index => m.range().start >= min_next,
                        _ => false,
                    })
                    .unwrap_or(0);
                self.find_replace.bump_rev();
                self.scroll_to_current_find_match(tx);
                true
            }
            MatchLocation::TableCell {
                block_id,
                block_index,
                row,
                col,
                range,
            } => {
                if self.mode != DocumentMode::Preview {
                    return false;
                }
                let snap = self.snapshot_block_for_history(block_id);
                let prepared = self
                    .find_replace
                    .cached_query()
                    .expect("cached_query must be populated");
                let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                else {
                    return false;
                };
                let Some(cell) = table.cell_mut(row, col) else {
                    return false;
                };
                if range.end > cell.text.len()
                    || !cell.text.is_char_boundary(range.start)
                    || !cell.text.is_char_boundary(range.end)
                {
                    return false;
                }
                let replacement = if needs_regex_expansion {
                    prepared.expand_replacement(&cell.text, range.clone(), &replacement_template)
                } else {
                    std::borrow::Cow::Borrowed(replacement_template.as_str())
                };
                let rep_len = replacement.len();
                cell.set_selection(range.start, range.end);
                cell.insert(&replacement);
                table.mark_cell_dirty(row, col);
                self.bump_block_rev(block_id);
                self.refresh_single_block_metadata(block_id);
                self.mark_block_modified(block_id);
                self.record_block_history(snap, false);
                let min_next = range.start + rep_len;
                self.find_replace.current = self
                    .find_replace
                    .matches
                    .iter()
                    .position(|m| match m {
                        MatchLocation::TableCell {
                            block_index: bi,
                            row: mr,
                            col: mc,
                            range: mr_range,
                            ..
                        } if *bi == block_index => {
                            (*mr, *mc) > (row, col)
                                || ((*mr, *mc) == (row, col) && mr_range.start >= min_next)
                        }
                        _ => m.block_index().is_some_and(|bi| bi > block_index),
                    })
                    .unwrap_or(0);
                self.find_replace.bump_rev();
                self.scroll_to_current_find_match(tx);
                true
            }
        }
    }

    pub(crate) fn replace_all_matches(&mut self, tx: &mut Tx) -> usize {
        if !self.find_replace.open || self.find_replace.matches.is_empty() {
            return 0;
        }
        if self.find_replace.ensure_prepared_query().is_empty() {
            return 0;
        }
        let replacement_template = self.find_replace.replacement.text.clone();
        let needs_regex_expansion =
            self.find_replace.use_regex && replacement_template.contains('$');
        let count = self.find_replace.matches.len();

        match self.mode {
            DocumentMode::Source | DocumentMode::Split => {
                let before_rev = self.edit_rev;
                let before_focus = self.current_focus_anchor();
                let mut out = String::with_capacity(self.edit.text.len());
                let mut cursor = 0usize;
                let prepared = self
                    .find_replace
                    .cached_query()
                    .expect("cached_query must be populated");
                for loc in &self.find_replace.matches {
                    if let MatchLocation::Source { range } = loc
                        && range.start >= cursor
                        && range.end <= self.edit.text.len()
                        && self.edit.text.is_char_boundary(range.start)
                        && self.edit.text.is_char_boundary(range.end)
                    {
                        out.push_str(&self.edit.text[cursor..range.start]);
                        if needs_regex_expansion {
                            let expanded = prepared.expand_replacement(
                                &self.edit.text,
                                range.clone(),
                                &replacement_template,
                            );
                            out.push_str(&expanded);
                        } else {
                            out.push_str(&replacement_template);
                        }
                        cursor = range.end;
                    }
                }
                out.push_str(&self.edit.text[cursor..]);
                let (start, removed, inserted) = history::diff_source_text(&self.edit.text, &out);
                if !removed.is_empty() || !inserted.is_empty() {
                    self.edit = TextEdit::new(out);
                    self.pending_source_snapshot = None;
                    self.mark_source_modified();
                    self.schedule_source_metadata_debounce(tx);
                    self.schedule_split_preview_sync(Some(tx));
                    self.history.push(history::HistoryEntry {
                        before_rev,
                        after_rev: self.edit_rev,
                        op: history::HistoryOp::SourceText {
                            start,
                            removed,
                            inserted,
                        },
                        before_focus,
                        after_focus: self.current_focus_anchor(),
                        coalesce_key: None,
                        timestamp_ms: now_ms(),
                    });
                }
                if !self.find_replace.matches.is_empty() {
                    self.find_replace.current = 0;
                    self.find_replace.bump_rev();
                    self.scroll_to_current_find_match(tx);
                }
                count
            }
            DocumentMode::Preview => {
                type TableCellBatch = ((usize, usize), Vec<Range<usize>>);
                enum BlockBatch {
                    Linear(Vec<Range<usize>>),
                    Table(Vec<TableCellBatch>),
                }
                let mut batches: Vec<(usize, u64, BlockBatch)> = Vec::new();
                for loc in &self.find_replace.matches {
                    let (Some(bi), Some(bid)) = (loc.block_index(), loc.block_id()) else {
                        continue;
                    };
                    if batches.last().is_none_or(|(last_bi, _, _)| *last_bi != bi) {
                        let batch = match loc {
                            MatchLocation::TableCell { .. } => BlockBatch::Table(Vec::new()),
                            _ => BlockBatch::Linear(Vec::new()),
                        };
                        batches.push((bi, bid, batch));
                    }
                    let Some((_, _, entry)) = batches.last_mut() else {
                        continue;
                    };
                    match (entry, loc) {
                        (BlockBatch::Linear(list), MatchLocation::Rich { range, .. })
                        | (BlockBatch::Linear(list), MatchLocation::Code { range, .. })
                        | (BlockBatch::Linear(list), MatchLocation::Frontmatter { range, .. })
                        | (BlockBatch::Linear(list), MatchLocation::MathBlock { range, .. })
                        | (BlockBatch::Linear(list), MatchLocation::FootnoteDef { range, .. })
                        | (BlockBatch::Linear(list), MatchLocation::Html { range, .. }) => {
                            list.push(range.clone());
                        }
                        (
                            BlockBatch::Table(cells),
                            MatchLocation::TableCell {
                                row, col, range, ..
                            },
                        ) => {
                            if cells.last().is_none_or(|(rc, _)| *rc != (*row, *col)) {
                                cells.push(((*row, *col), Vec::new()));
                            }
                            if let Some((_, list)) = cells.last_mut() {
                                list.push(range.clone());
                            }
                        }
                        _ => {}
                    }
                }

                let before_rev = self.edit_rev;
                let before_focus = self.current_focus_anchor();
                let mut patches = Vec::with_capacity(batches.len());
                for (block_index, block_id, batch) in batches {
                    let Some(before) = self.blocks.snapshot_block(block_index) else {
                        continue;
                    };
                    let Some(block_mut) = self.blocks.materialize_mut(block_index) else {
                        continue;
                    };
                    let prepared = self
                        .find_replace
                        .cached_query()
                        .expect("cached_query must be populated");
                    let mut changed = false;
                    match (block_mut, batch) {
                        (EditorBlock::Rich { edit, .. }, BlockBatch::Linear(ranges))
                        | (EditorBlock::Code { edit, .. }, BlockBatch::Linear(ranges))
                        | (EditorBlock::Frontmatter { edit, .. }, BlockBatch::Linear(ranges))
                        | (EditorBlock::MathBlock { edit, .. }, BlockBatch::Linear(ranges))
                        | (EditorBlock::FootnoteDef { edit, .. }, BlockBatch::Linear(ranges)) => {
                            changed = replace_text_edit_ranges_linear_with(
                                edit,
                                &ranges,
                                |text, range| {
                                    if needs_regex_expansion {
                                        prepared.expand_replacement(
                                            text,
                                            range.clone(),
                                            &replacement_template,
                                        )
                                    } else {
                                        std::borrow::Cow::Borrowed(replacement_template.as_str())
                                    }
                                },
                            );
                        }
                        (EditorBlock::Html { raw, .. }, BlockBatch::Linear(ranges)) => {
                            if let Some((rebuilt, _)) =
                                replace_ranges_linear_with(raw, &ranges, |text, range| {
                                    if needs_regex_expansion {
                                        prepared.expand_replacement(
                                            text,
                                            range.clone(),
                                            &replacement_template,
                                        )
                                    } else {
                                        std::borrow::Cow::Borrowed(replacement_template.as_str())
                                    }
                                })
                            {
                                *raw = rebuilt;
                                changed = true;
                            }
                        }
                        (EditorBlock::Table { table, .. }, BlockBatch::Table(cells)) => {
                            for ((r, c), ranges) in cells {
                                let cell_changed = table.cell_mut(r, c).is_some_and(|cell| {
                                    replace_text_edit_ranges_linear_with(
                                        cell,
                                        &ranges,
                                        |text, range| {
                                            if needs_regex_expansion {
                                                prepared.expand_replacement(
                                                    text,
                                                    range.clone(),
                                                    &replacement_template,
                                                )
                                            } else {
                                                std::borrow::Cow::Borrowed(
                                                    replacement_template.as_str(),
                                                )
                                            }
                                        },
                                    )
                                });
                                if cell_changed {
                                    changed = true;
                                    table.mark_cell_dirty(r, c);
                                }
                            }
                        }
                        _ => {}
                    }
                    if changed {
                        self.bump_block_rev(block_id);
                        if let Some(after) = self.blocks.snapshot_block(block_index) {
                            patches.push((block_index, before, after));
                        }
                    }
                }

                if !patches.is_empty() {
                    let modified_indices: Vec<usize> =
                        patches.iter().map(|(idx, _, _)| *idx).collect();
                    self.pending_edit_snapshot = None;
                    self.clear_layout_caches();
                    self.refresh_block_metadata();
                    self.mark_blocks_modified_for_indices(&modified_indices);
                    self.history.push(history::HistoryEntry {
                        before_rev,
                        after_rev: self.edit_rev,
                        op: history::HistoryOp::PatchBlocks { patches },
                        before_focus,
                        after_focus: self.current_focus_anchor(),
                        coalesce_key: None,
                        timestamp_ms: now_ms(),
                    });
                }
                if !self.find_replace.matches.is_empty() {
                    self.find_replace.current = 0;
                    self.find_replace.bump_rev();
                    self.scroll_to_current_find_match(tx);
                }
                count
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn apply_prepared_reload(
        &mut self,
        prepared: PreparedReload,
    ) -> Option<RetiredReloadData> {
        self.apply_prepared_reload_for_scale(prepared, self.cached_text_scale)
    }

    fn commit_prepared_block_reload(
        &mut self,
        edit: TextEdit,
        blocks: BlockStore,
        next_block_id: u64,
        metadata: BlockMetadata,
        text_scale: f32,
        target_scale: f32,
    ) -> RetiredReloadData {
        self.edit = edit;
        self.invalidate_source_line_starts();
        let old_blocks = std::mem::replace(&mut self.blocks, blocks);
        self.blocks.clear_pending_metadata_delta();
        self.next_block_id = self.next_block_id.max(next_block_id);
        self.cached_text_stats.set(metadata.total_text_stats);
        self.cached_source_stats_dirty.set(false);
        self.cached_source_headings_dirty = false;
        self.cached_image_key_index = None;
        let headings_changed = !headings_identity_equal(&self.cached_headings, &metadata.headings);
        let retired = RetiredReloadData {
            _blocks: old_blocks,
            _headings: std::mem::replace(&mut self.cached_headings, metadata.headings),
            _heading_keys: std::mem::replace(&mut self.cached_heading_keys, metadata.heading_keys),
            _row_keys: std::mem::replace(&mut self.cached_row_keys, metadata.row_keys),
            _ordered_nums: std::mem::replace(&mut self.cached_ordered_nums, metadata.ordered_nums),
            _code_indices: std::mem::replace(&mut self.cached_code_indices, metadata.code_indices),
            _image_blocks: std::mem::replace(&mut self.cached_image_blocks, metadata.image_blocks),
            _row_heights: std::mem::replace(&mut self.cached_row_heights, metadata.row_heights),
            _row_offsets: std::mem::replace(&mut self.cached_row_offsets, metadata.row_offsets),
            _block_text_stats: std::mem::replace(
                &mut self.cached_block_text_stats,
                metadata.block_text_stats,
            ),
        };
        if (target_scale - text_scale).abs() >= 1e-4 {
            let row_heights = self.blocks.all_row_heights(target_scale);
            self.cached_row_heights = row_heights;
            recompute_row_offsets_from(&mut self.cached_row_offsets, &self.cached_row_heights, 0);
            self.set_cached_text_scale(target_scale);
        } else {
            self.set_cached_text_scale(text_scale);
        }
        self.refresh_split_heading_offsets();
        self.structure_rev = self.structure_rev.wrapping_add(1);
        if headings_changed {
            self.headings_rev = self.headings_rev.wrapping_add(1);
        }
        retired
    }

    pub(crate) fn apply_prepared_reload_for_scale(
        &mut self,
        prepared: PreparedReload,
        effective_scale: f32,
    ) -> Option<RetiredReloadData> {
        let target_scale = sanitize_effective_text_scale(effective_scale);
        self.line_ending = prepared.line_ending;
        self.saved_fingerprint = prepared.saved_fingerprint;
        self.disk_metadata = prepared.disk_metadata;
        self.notice = None;
        self.dismissed_external_fingerprint = None;
        self.selection = None;
        self.selection_drag = None;
        self.copied_block = None;
        self.expanded_code.clear();
        self.collapsed_frontmatter.clear();
        self.folded_blocks.clear();
        self.cached_visible_blocks.clear();
        self.cached_visible_folded_counts.clear();
        self.cached_block_to_visible.clear();
        self.slash_dismissed_block = None;
        self.slash_selected = 0;
        self.clear_editor_focus();
        self.clear_history();
        self.clear_layout_caches();
        self.block_revs.clear();
        self.spellcheck.clear_results();
        self.mermaid_preview_debounce.clear();
        self.math_preview_debounce.clear();
        self.source_metadata_debounce_at = None;
        self.split_preview_dirty = false;
        self.split_preview_debounce_at = None;
        self.split_preview_in_flight = None;
        self.split_scroll_lock = None;
        self.active_heading = None;

        let retired = match prepared.body {
            PreparedReloadBody::Source { edit } => {
                if self.mode == DocumentMode::Split {
                    let blocks =
                        BlockStore::from_markdown(edit.text.clone(), &mut self.next_block_id);
                    let old_blocks = std::mem::replace(&mut self.blocks, blocks);
                    self.edit = *edit;
                    self.invalidate_source_line_starts();
                    self.set_cached_text_scale(target_scale);
                    let had_headings = !self.cached_headings.is_empty();
                    let retired = RetiredReloadData {
                        _blocks: old_blocks,
                        _headings: std::mem::take(&mut self.cached_headings),
                        _heading_keys: std::mem::take(&mut self.cached_heading_keys),
                        _row_keys: std::mem::take(&mut self.cached_row_keys),
                        _ordered_nums: std::mem::take(&mut self.cached_ordered_nums),
                        _code_indices: std::mem::take(&mut self.cached_code_indices),
                        _image_blocks: std::mem::take(&mut self.cached_image_blocks),
                        _row_heights: std::mem::take(&mut self.cached_row_heights),
                        _row_offsets: std::mem::take(&mut self.cached_row_offsets),
                        _block_text_stats: std::mem::take(&mut self.cached_block_text_stats),
                    };
                    if had_headings {
                        self.headings_rev = self.headings_rev.wrapping_add(1);
                    }
                    self.cached_image_key_index = None;
                    self.refresh_block_metadata();
                    self.refresh_split_heading_offsets();
                    Some(retired)
                } else {
                    if edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES {
                        self.cached_text_stats.set(count_text_stats(&edit.text));
                        self.cached_source_stats_dirty.set(false);
                    } else {
                        self.cached_source_stats_dirty.set(true);
                    }
                    self.cached_source_headings_dirty = true;
                    self.edit = *edit;
                    self.invalidate_source_line_starts();
                    let old_blocks = std::mem::replace(&mut self.blocks, BlockStore::empty());
                    self.set_cached_text_scale(target_scale);
                    self.cached_image_key_index = None;
                    let had_headings = !self.cached_headings.is_empty();
                    if had_headings {
                        self.headings_rev = self.headings_rev.wrapping_add(1);
                    }
                    Some(RetiredReloadData {
                        _blocks: old_blocks,
                        _headings: std::mem::take(&mut self.cached_headings),
                        _heading_keys: std::mem::take(&mut self.cached_heading_keys),
                        _row_keys: std::mem::take(&mut self.cached_row_keys),
                        _ordered_nums: std::mem::take(&mut self.cached_ordered_nums),
                        _code_indices: std::mem::take(&mut self.cached_code_indices),
                        _image_blocks: std::mem::take(&mut self.cached_image_blocks),
                        _row_heights: std::mem::take(&mut self.cached_row_heights),
                        _row_offsets: std::mem::take(&mut self.cached_row_offsets),
                        _block_text_stats: std::mem::take(&mut self.cached_block_text_stats),
                    })
                }
            }
            PreparedReloadBody::Preview {
                blocks,
                next_block_id,
                metadata,
                text_scale,
            } => {
                let edit = if self.mode == DocumentMode::Split {
                    TextEdit::new(blocks.to_markdown())
                } else {
                    TextEdit::new("")
                };
                Some(self.commit_prepared_block_reload(
                    edit,
                    *blocks,
                    next_block_id,
                    *metadata,
                    text_scale,
                    target_scale,
                ))
            }
            PreparedReloadBody::Split {
                edit,
                blocks,
                next_block_id,
                metadata,
                text_scale,
            } => Some(self.commit_prepared_block_reload(
                *edit,
                *blocks,
                next_block_id,
                *metadata,
                text_scale,
                target_scale,
            )),
        };

        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.saved_rev = Some(self.edit_rev);
        self.cached_dirty = false;
        self.cached_source_snapshot = None;
        self.cached_preview_snapshot = None;
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        self.dirty_reconcile_in_flight = None;
        self.auto_save_at = None;
        self.auto_save_in_flight_rev = None;
        self.auto_save_conflict_rev = None;
        self.recovery_snapshot_at = None;
        self.recovery_written_rev = None;
        self.sync_find_matches();
        retired
    }

    pub(crate) fn apply_recovered_contents(
        &mut self,
        recovered: String,
        disk_fingerprint: ContentFingerprint,
    ) {
        let text_scale = self.cached_text_scale;
        let prepared =
            PreparedReload::from_contents(recovered, self.mode, self.next_block_id, text_scale);
        let _ = self.apply_prepared_reload_for_scale(prepared, text_scale);
        self.saved_fingerprint = disk_fingerprint;
        self.saved_rev = None;
        self.cached_dirty = true;
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
        self.dirty_reconcile_in_flight = None;
        self.auto_save_at = None;
        self.auto_save_in_flight_rev = None;
        self.auto_save_conflict_rev = None;
        self.recovery_snapshot_at = None;
        self.recovery_written_rev = Some(self.edit_rev);
    }

    pub(crate) fn set_mode_for_restore(&mut self, mode: DocumentMode) {
        if self.mode == mode {
            return;
        }
        match mode {
            DocumentMode::Source => self.switch_to_source(),
            DocumentMode::Preview => self.switch_to_preview(),
            DocumentMode::Split => self.switch_to_split(),
        }
    }

    pub(crate) fn blank() -> Self {
        Self::new(String::new(), DocumentOrigin::Untitled)
    }

    pub(crate) fn from_template(contents: String, text_scale: f32) -> Self {
        let mut doc = Self::new_with_text_scale(contents, DocumentOrigin::Untitled, text_scale);
        doc.switch_to_preview();
        doc.saved_fingerprint = ContentFingerprint::of_str("");
        doc.saved_rev = None;
        doc.cached_dirty = true;
        doc
    }

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn file(contents: String, path: PathBuf) -> Self {
        Self::file_with_text_scale(contents, path, 1.0)
    }

    pub(crate) fn file_with_text_scale(contents: String, path: PathBuf, text_scale: f32) -> Self {
        Self::new_with_text_scale(contents, DocumentOrigin::File(path), text_scale)
    }

    pub(crate) fn file_with_canonical_path(
        contents: String,
        path: PathBuf,
        canonical_path: Option<PathBuf>,
        text_scale: f32,
    ) -> Self {
        let mut doc = Self::file_with_text_scale(contents, path, text_scale);
        doc.canonical_path = canonical_path;
        doc
    }

    pub(crate) fn with_disk_metadata(mut self, disk_metadata: Option<DiskMetadata>) -> Self {
        self.disk_metadata = disk_metadata;
        self
    }

    pub(crate) fn set_file_path(&mut self, path: PathBuf, canonical_path: Option<PathBuf>) {
        self.origin = DocumentOrigin::File(path);
        self.canonical_path = canonical_path;
        self.cached_image_key_index = None;
    }

    pub(crate) fn detach_as_untitled_duplicate(&mut self, original_path: PathBuf) {
        self.origin = DocumentOrigin::Untitled;
        self.canonical_path = None;
        self.cached_image_key_index = None;
        self.disk_metadata = None;
        self.saved_rev = None;
        self.cached_dirty = true;
        self.dismissed_external_fingerprint = None;
        self.notice = Some(DocumentNotice::DetachedDuplicate { original_path });
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        match &self.origin {
            DocumentOrigin::File(path) => Some(path.as_path()),
            DocumentOrigin::Untitled => None,
        }
    }

    pub(crate) fn canonical_path(&self) -> Option<&Path> {
        self.canonical_path.as_deref()
    }

    pub(crate) fn title(&self, lang: Language) -> String {
        match &self.origin {
            DocumentOrigin::Untitled => strings(lang).untitled_doc.to_owned(),
            DocumentOrigin::File(path) => file_name(path),
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
thread_local! {
    static RECORD_PARSE_HEADINGS_ON_THREAD: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn parse_headings_count_on_current_thread() -> usize {
    RECORD_PARSE_HEADINGS_ON_THREAD.with(Cell::get)
}

pub(crate) fn parse_headings(source: &str) -> Vec<ParsedHeading> {
    #[cfg(test)]
    RECORD_PARSE_HEADINGS_ON_THREAD.with(|c| c.set(c.get() + 1));

    let options = crate::rich_md::markdown_options();
    let mut found = Vec::new();
    let mut container_depth = 0usize;
    let mut current: Option<ParsedHeading> = None;

    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) if container_depth == 0 => {
                let offset = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
                current = Some(ParsedHeading {
                    level: level as usize,
                    text: String::new(),
                    offset,
                });
            }
            Event::Start(
                Tag::BlockQuote(_)
                | Tag::List(_)
                | Tag::Item
                | Tag::MetadataBlock(_)
                | Tag::FootnoteDefinition(_),
            ) => container_depth += 1,
            Event::End(
                TagEnd::BlockQuote(_)
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::MetadataBlock(_)
                | TagEnd::FootnoteDefinition,
            ) => {
                container_depth -= 1;
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(heading) = current.take()
                    && !heading.text.trim().is_empty()
                {
                    found.push(heading);
                }
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(heading) = &mut current {
                    heading.text.push_str(&text);
                }
            }
            Event::SoftBreak => {
                if let Some(heading) = &mut current
                    && !heading.text.is_empty()
                {
                    heading.text.push(' ');
                }
            }
            Event::HardBreak => {
                if let Some(heading) = &mut current {
                    heading.text.push('\n');
                }
            }
            _ => {}
        }
    }

    found
}

pub(crate) fn headings(source: &str) -> Vec<Heading> {
    let mut occurrences: HashMap<(usize, u64), usize> = HashMap::new();
    parse_headings(source)
        .into_iter()
        .map(|parsed| {
            let ParsedHeading {
                level,
                text,
                offset,
            } = parsed;
            let digest = fnv1a(&text);
            let occurrence = occurrences.entry((level, digest)).or_insert(0);
            let key = format!("h{level}-{digest:016x}-{occurrence}");
            *occurrence += 1;
            Heading {
                level,
                text,
                offset,
                key,
                block_id: 0,
                block_index: 0,
            }
        })
        .collect()
}

pub(crate) fn find_rich_block_mut(
    blocks: &mut BlockStore,
    block_id: u64,
) -> Option<(usize, &mut RichBlockKind, &mut TextEdit)> {
    let idx = blocks.position_by_id(block_id)?;
    match blocks.materialize_mut(idx)? {
        EditorBlock::Rich { kind, edit, .. } => Some((idx, kind, edit)),
        _ => None,
    }
}

pub(crate) fn find_code_block_mut(blocks: &mut BlockStore, block_id: u64) -> Option<&mut TextEdit> {
    match blocks.materialize_by_id_mut(block_id)? {
        EditorBlock::Code { edit, .. } => Some(edit),
        _ => None,
    }
}

fn collect_block_matches(
    block_index: usize,
    block: SearchableBlock<'_>,
    prepared: &PreparedQuery,
    out: &mut Vec<MatchLocation>,
) {
    match block {
        SearchableBlock::Rich { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::Rich {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
        SearchableBlock::Code { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::Code {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
        SearchableBlock::Table { id, table } => {
            table.for_each_cell(|row, col, cell_text| {
                for range in prepared.find_matches(cell_text) {
                    out.push(MatchLocation::TableCell {
                        block_id: id,
                        block_index,
                        row,
                        col,
                        range,
                    });
                }
            });
        }
        SearchableBlock::Frontmatter { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::Frontmatter {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
        SearchableBlock::MathBlock { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::MathBlock {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
        SearchableBlock::FootnoteDef { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::FootnoteDef {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
        SearchableBlock::Html { id, text } => {
            for range in prepared.find_matches(text) {
                out.push(MatchLocation::Html {
                    block_id: id,
                    block_index,
                    range,
                });
            }
        }
    }
}

type AppliedReplacement<'a> = (Range<usize>, std::borrow::Cow<'a, str>);

pub(crate) fn replace_ranges_linear_with<'a>(
    text: &str,
    ranges: &[Range<usize>],
    mut replacement_for: impl FnMut(&str, &Range<usize>) -> std::borrow::Cow<'a, str>,
) -> Option<(String, Vec<AppliedReplacement<'a>>)> {
    if ranges.is_empty() {
        return None;
    }
    let mut applied = Vec::with_capacity(ranges.len());
    let mut cursor = 0usize;
    let mut removed_len = 0usize;
    let mut added_len = 0usize;
    for range in ranges {
        if range.start >= cursor
            && range.start <= range.end
            && range.end <= text.len()
            && text.is_char_boundary(range.start)
            && text.is_char_boundary(range.end)
        {
            let rep = replacement_for(text, range);
            removed_len = removed_len.saturating_add(range.end - range.start);
            added_len = added_len.saturating_add(rep.len());
            applied.push((range.clone(), rep));
            cursor = range.end;
        }
    }
    if applied.is_empty() {
        return None;
    }

    let expected_len = text
        .len()
        .saturating_sub(removed_len)
        .saturating_add(added_len);
    let mut out = String::with_capacity(expected_len);
    let mut copy_cursor = 0usize;
    for (range, rep) in &applied {
        out.push_str(&text[copy_cursor..range.start]);
        out.push_str(rep);
        copy_cursor = range.end;
    }
    out.push_str(&text[copy_cursor..]);
    Some((out, applied))
}

pub(crate) fn replace_text_edit_ranges_linear_with<'a>(
    edit: &mut TextEdit,
    ranges: &[Range<usize>],
    replacement_for: impl FnMut(&str, &Range<usize>) -> std::borrow::Cow<'a, str>,
) -> bool {
    let Some((rebuilt, applied)) = replace_ranges_linear_with(&edit.text, ranges, replacement_for)
    else {
        return false;
    };

    let remapped_marks = if !edit.marks().is_empty() {
        let mut prefix_deltas = Vec::with_capacity(applied.len() + 1);
        let mut cum_delta = 0isize;
        prefix_deltas.push(0isize);
        for (range, rep) in &applied {
            let match_len = range.end - range.start;
            cum_delta += rep.len() as isize - match_len as isize;
            prefix_deltas.push(cum_delta);
        }

        let remap_pos = |pos: usize| -> usize {
            let idx = applied.partition_point(|(r, _)| r.end <= pos);
            if let Some((range, rep)) = applied.get(idx)
                && pos > range.start
            {
                range
                    .start
                    .saturating_add_signed(prefix_deltas[idx])
                    .saturating_add(rep.len())
            } else {
                pos.saturating_add_signed(prefix_deltas[idx])
            }
        };

        let marks = edit
            .marks()
            .iter()
            .filter_map(|m| {
                let start = remap_pos(m.start);
                let end = remap_pos(m.end);
                (start < end).then(|| MarkRange::new(start..end, m.mark.clone()))
            })
            .collect::<Vec<_>>();
        Some(marks)
    } else {
        None
    };

    edit.text = rebuilt;
    if let Some(marks) = remapped_marks {
        edit.set_marks(marks);
    }
    let first_end = applied[0].0.start.saturating_add(applied[0].1.len());
    edit.set_caret(first_end);
    edit.sync_invariants();
    true
}

impl OpenDocument {
    pub(crate) fn replace_rich_range_with_undo(
        &mut self,
        block_id: u64,
        range: Range<usize>,
        replacement: &str,
    ) -> bool {
        self.ensure_edit_snapshot(block_id, None);
        let replaced = match self.blocks.materialize_by_id_mut(block_id) {
            Some(EditorBlock::Rich { edit, .. }) | Some(EditorBlock::FootnoteDef { edit, .. }) => {
                replace_text_edit_ranges_linear_with(edit, std::slice::from_ref(&range), |_, _| {
                    std::borrow::Cow::Borrowed(replacement)
                })
            }
            _ => false,
        };
        if !replaced {
            self.pending_edit_snapshot = None;
            return false;
        }
        self.commit_edit_snapshot(block_id, None, false);
        self.spellcheck.invalidate_block(block_id);
        true
    }

    pub(crate) fn replace_source_range_with_undo(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        tx: Option<&mut Tx>,
    ) -> bool {
        self.ensure_source_snapshot();
        let replaced = replace_text_edit_ranges_linear_with(
            &mut self.edit,
            std::slice::from_ref(&range),
            |_, _| std::borrow::Cow::Borrowed(replacement),
        );
        if !replaced {
            self.pending_source_snapshot = None;
            return false;
        }
        match tx {
            Some(tx) => self.commit_source_snapshot_with_coalesce_and_tx(false, tx),
            None => self.commit_source_snapshot_with_coalesce(false),
        }
        self.spellcheck.invalidate_source();
        true
    }
}

#[cfg(test)]
pub(crate) fn replace_text_edit_ranges_linear(
    edit: &mut TextEdit,
    ranges: &[Range<usize>],
    replacement: &str,
) -> bool {
    replace_text_edit_ranges_linear_with(edit, ranges, |_, _| {
        std::borrow::Cow::Borrowed(replacement)
    })
}

#[derive(Clone, Copy)]
struct HitBlockCandidate {
    idx: usize,
    id: u64,
    rect: [f32; 4],
}

#[derive(Default)]
struct HitBlockScan {
    first: Option<HitBlockCandidate>,
    last: Option<HitBlockCandidate>,
    containing: Option<HitBlockCandidate>,
    above: Option<HitBlockCandidate>,
    below: Option<HitBlockCandidate>,
}

impl HitBlockScan {
    fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    fn visit(&mut self, idx: usize, id: u64, rect: [f32; 4], wy: f32) {
        let cand = HitBlockCandidate { idx, id, rect };
        if self.first.is_none_or(|f| idx < f.idx) {
            self.first = Some(cand);
        }
        if self.last.is_none_or(|l| idx > l.idx) {
            self.last = Some(cand);
        }
        let top = rect[1];
        let bottom = rect[1] + rect[3];
        if wy >= top && wy <= bottom {
            if self.containing.is_none_or(|c| idx < c.idx) {
                self.containing = Some(cand);
            }
        } else if wy > bottom {
            if self.above.is_none_or(|a| idx > a.idx) {
                self.above = Some(cand);
            }
        } else if wy < top && self.below.is_none_or(|b| idx < b.idx) {
            self.below = Some(cand);
        }
    }

    fn finish(self, wy: f32) -> Option<(usize, u64, [f32; 4], Option<bool>)> {
        let first = self.first?;
        let last = self.last?;
        if wy <= first.rect[1] {
            return Some((first.idx, first.id, first.rect, Some(false)));
        }
        if wy >= last.rect[1] + last.rect[3] {
            return Some((last.idx, last.id, last.rect, Some(true)));
        }
        if let Some(c) = self.containing {
            return Some((c.idx, c.id, c.rect, None));
        }
        if let (Some(prev), Some(next)) = (self.above, self.below) {
            let prev_bottom = prev.rect[1] + prev.rect[3];
            let next_top = next.rect[1];
            if wy < (prev_bottom + next_top) * 0.5 {
                return Some((prev.idx, prev.id, prev.rect, Some(true)));
            }
            return Some((next.idx, next.id, next.rect, Some(false)));
        }
        Some((last.idx, last.id, last.rect, Some(true)))
    }
}

#[cfg(test)]
mod hit_test_doc_point_tests {
    use super::*;
    use crate::hit_test::rich_style_for_kit;
    use crate::settings;

    fn reference_hit_test_doc_point(
        doc: &OpenDocument,
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> Option<selection::DocPoint> {
        let mut mounted: Vec<(usize, u64, [f32; 4])> = Vec::new();
        for &block_id in doc.block_rects.keys() {
            if let Some(idx) = doc.blocks.position_by_id(block_id)
                && let Some(rect) = doc.block_window_rect(block_id)
            {
                mounted.push((idx, block_id, rect));
            }
        }
        if mounted.is_empty() {
            for &block_id in doc.rich_field_doc_rects.keys() {
                if let Some(idx) = doc.blocks.position_by_id(block_id)
                    && let Some(rect) = doc.rich_field_window_rect(block_id)
                {
                    mounted.push((idx, block_id, rect));
                }
            }
        }
        if mounted.is_empty() {
            return None;
        }
        mounted.sort_unstable_by_key(|(idx, _, _)| *idx);

        let first = mounted[0];
        let last = *mounted.last()?;
        let (target_idx, target_id, target_rect, edge_hint) = if wy <= first.2[1] {
            (first.0, first.1, first.2, Some(false))
        } else if wy >= last.2[1] + last.2[3] {
            (last.0, last.1, last.2, Some(true))
        } else {
            let mut chosen = None;
            for i in 0..mounted.len() {
                let cur = mounted[i];
                let r = cur.2;
                if wy >= r[1] && wy <= r[1] + r[3] {
                    chosen = Some((cur.0, cur.1, r, None));
                    break;
                }
                if i + 1 < mounted.len() {
                    let next = mounted[i + 1];
                    let prev_bottom = r[1] + r[3];
                    let next_top = next.2[1];
                    if wy > prev_bottom && wy < next_top {
                        if wy < (prev_bottom + next_top) * 0.5 {
                            chosen = Some((cur.0, cur.1, r, Some(true)));
                        } else {
                            chosen = Some((next.0, next.1, next.2, Some(false)));
                        }
                        break;
                    }
                }
            }
            chosen.unwrap_or((last.0, last.1, last.2, Some(true)))
        };

        doc.blocks
            .with_block(target_idx, doc.focused_block, |block| match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    let r = doc.rich_field_window_rect(target_id).unwrap_or(target_rect);
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => edit.text.len(),
                        None if wy <= r[1] => 0,
                        None if wy >= r[1] + r[3] => edit.text.len(),
                        None => hit_test_rich_edit(
                            edit,
                            rich_text_style_with_line_height(*kind, k, doc.cached_line_height),
                            rich_style,
                            Align::Start,
                            false,
                            sans,
                            mono,
                            r[2],
                            r[3],
                            wx - r[0],
                            wy - r[1],
                        ),
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
                _ => {
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => usize::MAX,
                        None => 1,
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
            })
    }

    #[test]
    fn hit_test_doc_point_matches_reference_across_blocks_gaps_and_edges() {
        settings::register_bundled_fonts();
        let source = "# Heading One\n\nFirst paragraph with some text.\n\n```rust\nlet x = 1;\n```\n\nFinal paragraph here.\n";
        let mut doc = OpenDocument::new(
            source.to_string(),
            DocumentOrigin::File(std::path::PathBuf::from("test.md")),
        );
        let k = Kit::neutral(false);
        let rich_style = rich_style_for_kit(&k);
        let (sans, mono) = settings::AppearanceSettings::default().font_families();

        // Empty rects returns None.
        assert_eq!(
            doc.hit_test_doc_point(40.0, 50.0, &sans, &mono, rich_style, &k),
            None
        );

        assert!(doc.blocks.len() >= 4);
        let id0 = doc.blocks.id_at(0).unwrap();
        let id1 = doc.blocks.id_at(1).unwrap();
        let id2 = doc.blocks.id_at(2).unwrap();
        let id3 = doc.blocks.id_at(3).unwrap();

        // Mount blocks with deliberate gaps: [20..56], [70..95], [115..165], [165..190] (touching last two).
        doc.block_rects.insert(id0, [10.0, 20.0, 400.0, 36.0]);
        doc.block_rects.insert(id1, [10.0, 70.0, 400.0, 25.0]);
        doc.block_rects.insert(id2, [10.0, 115.0, 400.0, 50.0]);
        doc.block_rects.insert(id3, [10.0, 165.0, 400.0, 25.0]);

        let sample_ys = [
            -10.0, // above first
            20.0,  // exact top of first
            35.0,  // inside first (heading)
            56.0,  // exact bottom of first
            60.0,  // gap between 0 & 1, above midpoint (63.0)
            62.9,  // gap just above midpoint
            63.0,  // exact midpoint -> next block start
            65.0,  // gap below midpoint
            70.0,  // exact top of second
            82.0,  // inside second (paragraph)
            95.0,  // exact bottom of second
            100.0, // gap between 1 & 2, above midpoint (105.0)
            105.0, // exact midpoint -> code block start
            110.0, // gap below midpoint -> code block start
            140.0, // inside third (code block)
            165.0, // exact boundary of touching blocks 2 & 3 (tie-break -> earlier block)
            175.0, // inside fourth (final paragraph)
            190.0, // exact bottom of last
            250.0, // below last
        ];

        for &wy in &sample_ys {
            for &wx in &[0.0, 45.0, 120.0, 500.0] {
                let expected =
                    reference_hit_test_doc_point(&doc, wx, wy, &sans, &mono, rich_style, &k);
                let actual = doc.hit_test_doc_point(wx, wy, &sans, &mono, rich_style, &k);
                assert_eq!(actual, expected, "mismatch at ({wx}, {wy})");
            }
        }

        // Verify key semantic cases explicitly.
        // Above first -> first block start (offset 0)
        assert_eq!(
            doc.hit_test_doc_point(50.0, 5.0, &sans, &mono, rich_style, &k),
            Some(selection::DocPoint {
                block_id: id0,
                offset: 0,
            })
        );
        // Gap above midpoint -> previous block end
        let p0_len = doc
            .blocks
            .with_block(0, None, |b| b.rich_edit().unwrap().text.len())
            .unwrap();
        assert_eq!(
            doc.hit_test_doc_point(50.0, 60.0, &sans, &mono, rich_style, &k),
            Some(selection::DocPoint {
                block_id: id0,
                offset: p0_len,
            })
        );
        // Gap at/below midpoint -> next block start
        assert_eq!(
            doc.hit_test_doc_point(50.0, 63.0, &sans, &mono, rich_style, &k),
            Some(selection::DocPoint {
                block_id: id1,
                offset: 0,
            })
        );
        // Touching boundary between block 2 and 3 -> earlier block (id2, non-rich -> offset 1)
        assert_eq!(
            doc.hit_test_doc_point(50.0, 165.0, &sans, &mono, rich_style, &k),
            Some(selection::DocPoint {
                block_id: id2,
                offset: 1,
            })
        );
        // Below last -> last block end
        let p3_len = doc
            .blocks
            .with_block(3, None, |b| b.rich_edit().unwrap().text.len())
            .unwrap();
        assert_eq!(
            doc.hit_test_doc_point(50.0, 240.0, &sans, &mono, rich_style, &k),
            Some(selection::DocPoint {
                block_id: id3,
                offset: p3_len,
            })
        );

        // Fallback to rich_field_doc_rects when block_rects is empty.
        doc.block_rects.clear();
        doc.canvas_y = 10.0;
        doc.rich_field_doc_rects
            .insert(id0, [10.0, 10.0, 400.0, 36.0]);
        doc.rich_field_doc_rects
            .insert(id1, [10.0, 60.0, 400.0, 25.0]);
        for &wy in &[5.0, 35.0, 60.0, 63.0, 82.0, 120.0] {
            let expected =
                reference_hit_test_doc_point(&doc, 60.0, wy, &sans, &mono, rich_style, &k);
            let actual = doc.hit_test_doc_point(60.0, wy, &sans, &mono, rich_style, &k);
            assert_eq!(actual, expected, "fallback mismatch at wy={wy}");
        }
    }

    #[test]
    fn apply_drag_selection_gates_unchanged_multi_block_and_table_cell_updates() {
        let source = "First paragraph.\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n\nSecond paragraph.\n";
        let mut doc = OpenDocument::new(
            source.to_string(),
            DocumentOrigin::File(std::path::PathBuf::from("drag_gate.md")),
        );
        let id0 = doc.blocks.id_at(0).unwrap();
        let id_tbl = doc.blocks.id_at(1).unwrap();
        let id2 = doc.blocks.id_at(2).unwrap();

        let sel_blocks_1 = selection::PreviewSelection::Blocks(selection::MultiBlockSelection {
            anchor: selection::DocPoint {
                block_id: id0,
                offset: 2,
            },
            focus: selection::DocPoint {
                block_id: id2,
                offset: 5,
            },
        });
        let sel_blocks_2 = selection::PreviewSelection::Blocks(selection::MultiBlockSelection {
            anchor: selection::DocPoint {
                block_id: id0,
                offset: 2,
            },
            focus: selection::DocPoint {
                block_id: id2,
                offset: 9,
            },
        });

        // Initial multi-block selection with an active focused block returns true and clears focus.
        doc.focus_rich_block(id0, Some(2));
        assert_eq!(doc.focused_block, Some(id0));
        let mut tx = Tx::default();
        assert!(doc.apply_drag_selection(sel_blocks_1, true, &mut tx));
        assert_eq!(doc.selection, Some(sel_blocks_1));
        assert_eq!(doc.focused_block, None);

        // Repeating the identical multi-block selection while unfocused returns false (live-only).
        let mut tx = Tx::default();
        assert!(!doc.apply_drag_selection(sel_blocks_1, true, &mut tx));
        assert_eq!(doc.selection, Some(sel_blocks_1));

        // Same selection while a block is focused must still update and clear focus.
        doc.focus_rich_block(id0, Some(2));
        let mut tx = Tx::default();
        assert!(doc.apply_drag_selection(sel_blocks_1, true, &mut tx));
        assert_eq!(doc.focused_block, None);

        // Moving focus to a new offset returns true and updates selection.
        let mut tx = Tx::default();
        assert!(doc.apply_drag_selection(sel_blocks_2, true, &mut tx));
        assert_eq!(doc.selection, Some(sel_blocks_2));

        // Repeating the new selection returns false.
        let mut tx = Tx::default();
        assert!(!doc.apply_drag_selection(sel_blocks_2, true, &mut tx));

        // Multi-cell table selection: initial change returns true, identical cell returns false,
        // crossing to a new cell returns true.
        let sel_cells_1 = selection::PreviewSelection::TableCells(selection::TableCellSelection {
            block_id: id_tbl,
            anchor: (0, 0),
            focus: (1, 0),
        });
        let sel_cells_2 = selection::PreviewSelection::TableCells(selection::TableCellSelection {
            block_id: id_tbl,
            anchor: (0, 0),
            focus: (1, 1),
        });
        let mut tx = Tx::default();
        assert!(doc.apply_drag_selection(sel_cells_1, false, &mut tx));
        assert_eq!(doc.selection, Some(sel_cells_1));

        let mut tx = Tx::default();
        assert!(!doc.apply_drag_selection(sel_cells_1, false, &mut tx));

        let mut tx = Tx::default();
        assert!(doc.apply_drag_selection(sel_cells_2, false, &mut tx));
        assert_eq!(doc.selection, Some(sel_cells_2));

        let mut tx = Tx::default();
        assert!(!doc.apply_drag_selection(sel_cells_2, false, &mut tx));
    }

    #[test]
    fn prune_offscreen_layout_caches_evicts_offscreen_and_preserves_visible_hit_testing() {
        settings::register_bundled_fonts();
        let mut source = String::new();
        for i in 0..240 {
            if i % 40 == 0 {
                source.push_str(&format!("# Heading {i}\n\n"));
            } else if i % 40 == 10 {
                source.push_str(&format!("| A{i} | B{i} |\n|:--|:--|\n| 1 | 2 |\n\n"));
            } else {
                source.push_str(&format!("Paragraph number {i} with sample text.\n\n"));
            }
        }
        let mut doc = OpenDocument::new(
            source,
            DocumentOrigin::File(std::path::PathBuf::from("prune_evict.md")),
        );
        let k = Kit::neutral(false);
        let rich_style = rich_style_for_kit(&k);
        let (sans, mono) = settings::AppearanceSettings::default().font_families();

        let viewport_h = 800.0;
        let row_pitch = 40.0;
        let row_h = 30.0;
        // Position block 120 near the top of the viewport (window y = 0).
        doc.canvas_y = -(120.0 * row_pitch);

        for i in 0..doc.blocks.len() {
            let id = doc.blocks.id_at(i).unwrap();
            let doc_y = i as f32 * row_pitch;
            let win_y = doc_y + doc.canvas_y;
            doc.block_doc_y.insert(id, doc_y);
            doc.block_rects.insert(id, [10.0, win_y, 600.0, row_h]);
            if doc.blocks.is_rich_at(i) {
                doc.rich_field_doc_rects
                    .insert(id, [10.0, doc_y, 600.0, row_h]);
            } else if i % 40 == 10 {
                doc.record_table_cell_doc_rect(id, 0, 0, [10.0, doc_y, 300.0, 15.0]);
                doc.record_table_cell_doc_rect(id, 1, 0, [10.0, doc_y + 15.0, 300.0, 15.0]);
            }
        }

        let visible_samples: Vec<(f32, f32, Option<selection::DocPoint>)> = (0..18)
            .map(|step| {
                let wy = 15.0 + step as f32 * row_pitch;
                let wx = 80.0;
                (
                    wx,
                    wy,
                    doc.hit_test_doc_point(wx, wy, &sans, &mono, rich_style, &k),
                )
            })
            .collect();

        let total_blocks = doc.blocks.len();
        doc.prune_offscreen_layout_caches(viewport_h);

        assert_eq!(doc.last_prune_canvas_y, Some(doc.canvas_y));
        // Margin is max(800, 1000) = 1000 => window [-1000, 1800] => ~71 rows at pitch 40.
        assert!(
            doc.block_rects.len() < 90,
            "expected off-screen block_rects to be pruned, got {}",
            doc.block_rects.len()
        );
        assert!(
            doc.rich_field_doc_rects.len() < 90,
            "expected off-screen rich_field_doc_rects to be pruned, got {}",
            doc.rich_field_doc_rects.len()
        );
        // Far above (block 0, win_y = -4800) and far below (last block) must be evicted.
        let first_id = doc.blocks.id_at(0).unwrap();
        let last_id = doc.blocks.id_at(total_blocks - 1).unwrap();
        assert!(!doc.block_rects.contains_key(&first_id));
        assert!(!doc.rich_field_doc_rects.contains_key(&first_id));
        assert!(!doc.block_rects.contains_key(&last_id));
        // Off-screen table (block 10, win_y = -4400) evicted; visible table (block 130, win_y = 400) retained.
        let offscreen_table_id = doc.blocks.id_at(10).unwrap();
        let visible_table_id = doc.blocks.id_at(130).unwrap();
        assert!(!doc.table_cell_doc_rects.contains_key(&offscreen_table_id));
        assert!(doc.table_cell_doc_rects.contains_key(&visible_table_id));
        // block_doc_y must remain untouched for heading scroll spy.
        assert_eq!(doc.block_doc_y.len(), total_blocks);

        // Hit-testing visible coordinates must produce identical results after pruning.
        for (wx, wy, expected) in visible_samples {
            let actual = doc.hit_test_doc_point(wx, wy, &sans, &mono, rich_style, &k);
            assert_eq!(actual, expected, "hit_test mismatch at ({wx}, {wy})");
        }

        // Scroll hysteresis: re-insert > 128 off-screen entries and move canvas_y by < viewport_h * 0.5.
        for i in 0..total_blocks {
            let id = doc.blocks.id_at(i).unwrap();
            let doc_y = i as f32 * row_pitch;
            doc.block_rects
                .insert(id, [10.0, doc_y + doc.canvas_y, 600.0, row_h]);
        }
        let prev_prune_y = doc.last_prune_canvas_y.unwrap();
        doc.canvas_y = prev_prune_y - 100.0;
        doc.prune_offscreen_layout_caches(viewport_h);
        assert_eq!(doc.block_rects.len(), total_blocks);
        assert_eq!(doc.last_prune_canvas_y, Some(prev_prune_y));

        // Moving >= viewport_h * 0.5 triggers pruning again.
        doc.canvas_y = prev_prune_y - 450.0;
        doc.prune_offscreen_layout_caches(viewport_h);
        assert!(doc.block_rects.len() < 90);
        assert_eq!(doc.last_prune_canvas_y, Some(doc.canvas_y));

        // clear_layout_caches and sync_text_scale reset last_prune_canvas_y.
        doc.clear_layout_caches();
        assert_eq!(doc.last_prune_canvas_y, None);

        doc.last_prune_canvas_y = Some(-500.0);
        assert!(doc.sync_text_scale(1.25));
        assert_eq!(doc.last_prune_canvas_y, None);
    }

    #[test]
    fn prune_offscreen_layout_caches_pins_focus_and_active_drags() {
        let mut source = String::new();
        source.push_str("Pinned focused paragraph.\n\n");
        source.push_str("Pinned rich drag paragraph.\n\n");
        source.push_str("| H1 | H2 |\n|:--|:--|\n| a | b |\n\n");
        source.push_str("```rust\nfn atomic() {}\n```\n\n");
        source.push_str("Pinned block drag paragraph.\n\n");
        for i in 0..220 {
            source.push_str(&format!("Filler paragraph {i}.\n\n"));
        }
        let mut doc = OpenDocument::new(
            source,
            DocumentOrigin::File(std::path::PathBuf::from("prune_pins.md")),
        );

        let focused_id = doc.blocks.id_at(0).unwrap();
        let rich_drag_id = doc.blocks.id_at(1).unwrap();
        let table_drag_id = doc.blocks.id_at(2).unwrap();
        let atomic_drag_id = doc.blocks.id_at(3).unwrap();
        let block_drag_idx = 4usize;
        let block_drag_id = doc.blocks.id_at(block_drag_idx).unwrap();
        let unpinned_neighbor_id = doc.blocks.id_at(5).unwrap();

        let populate_all = |doc: &mut OpenDocument| {
            doc.last_prune_canvas_y = None;
            doc.canvas_y = -6000.0;
            for i in 0..doc.blocks.len() {
                let id = doc.blocks.id_at(i).unwrap();
                let doc_y = i as f32 * 40.0;
                doc.block_doc_y.insert(id, doc_y);
                doc.block_rects
                    .insert(id, [10.0, doc_y + doc.canvas_y, 600.0, 30.0]);
                if doc.blocks.is_rich_at(i) {
                    doc.rich_field_doc_rects
                        .insert(id, [10.0, doc_y, 600.0, 30.0]);
                }
            }
            doc.record_table_cell_doc_rect(table_drag_id, 0, 0, [10.0, 80.0, 300.0, 15.0]);
            doc.record_table_cell_doc_rect(table_drag_id, 1, 0, [10.0, 95.0, 300.0, 15.0]);
        };

        // 1. Focused block + Rich drag + Block drag
        populate_all(&mut doc);
        doc.focused_block = Some(focused_id);
        doc.selection_drag = Some(selection::SelectionDrag::Rich {
            anchor: selection::DocPoint {
                block_id: rich_drag_id,
                offset: 0,
            },
            start_window: [20.0, 20.0],
            active_multi: true,
        });
        doc.block_drag = Some(BlockDragState {
            from: block_drag_idx,
            origin_y: 160.0,
            target_slot: 150,
            moved: true,
        });
        doc.prune_offscreen_layout_caches(800.0);

        assert!(doc.block_rects.contains_key(&focused_id));
        assert!(doc.rich_field_doc_rects.contains_key(&focused_id));
        assert!(doc.block_rects.contains_key(&rich_drag_id));
        assert!(doc.rich_field_doc_rects.contains_key(&rich_drag_id));
        assert!(doc.block_rects.contains_key(&block_drag_id));
        assert!(doc.rich_field_doc_rects.contains_key(&block_drag_id));
        assert!(!doc.block_rects.contains_key(&unpinned_neighbor_id));
        assert!(!doc.rich_field_doc_rects.contains_key(&unpinned_neighbor_id));
        assert!(!doc.table_cell_doc_rects.contains_key(&table_drag_id));

        // 2. TableCell drag pins both block_rects and table_cell_doc_rects
        populate_all(&mut doc);
        doc.focused_block = None;
        doc.block_drag = None;
        doc.selection_drag = Some(selection::SelectionDrag::TableCell {
            block_id: table_drag_id,
            anchor_cell: (0, 0),
            anchor_offset: 0,
            start_window: [20.0, 20.0],
            crossed_cell: true,
        });
        doc.prune_offscreen_layout_caches(800.0);

        assert!(doc.block_rects.contains_key(&table_drag_id));
        assert!(doc.table_cell_doc_rects.contains_key(&table_drag_id));
        assert!(!doc.block_rects.contains_key(&focused_id));
        assert!(!doc.block_rects.contains_key(&unpinned_neighbor_id));

        // 3. AtomicBlock drag pins the atomic block
        populate_all(&mut doc);
        doc.selection_drag = Some(selection::SelectionDrag::AtomicBlock {
            block_id: atomic_drag_id,
            start_window: [20.0, 20.0],
            active_multi: true,
        });
        doc.prune_offscreen_layout_caches(800.0);

        assert!(doc.block_rects.contains_key(&atomic_drag_id));
        assert!(!doc.block_rects.contains_key(&table_drag_id));
        assert!(!doc.table_cell_doc_rects.contains_key(&table_drag_id));
    }

    #[test]
    fn prune_offscreen_layout_caches_bounds_cache_and_hit_test_scaling() {
        settings::register_bundled_fonts();
        let total_blocks = 2_500usize;
        let mut source = String::with_capacity(total_blocks * 48);
        for i in 0..total_blocks {
            source.push_str(&format!(
                "Paragraph {i} with representative prose text.\n\n"
            ));
        }

        let mut pruned_doc = OpenDocument::new(
            source.clone(),
            DocumentOrigin::File(std::path::PathBuf::from("scaling_pruned.md")),
        );
        let mut unpruned_doc = OpenDocument::new(
            source,
            DocumentOrigin::File(std::path::PathBuf::from("scaling_unpruned.md")),
        );

        let viewport_h = 800.0;
        let row_pitch = 40.0;
        let row_h = 30.0;
        let overscan_above = viewport_h * 0.60;
        let overscan_below = viewport_h * 0.50;
        let max_scroll = (total_blocks as f32 * row_pitch - viewport_h).max(0.0);

        let mut max_pruned_block_rects = 0usize;
        let mut max_pruned_rich_rects = 0usize;
        let mut scroll_y = 0.0f32;
        while scroll_y <= max_scroll {
            let canvas_y = -scroll_y;
            pruned_doc.canvas_y = canvas_y;
            unpruned_doc.canvas_y = canvas_y;

            let first_visible = ((scroll_y - overscan_above).max(0.0) / row_pitch).floor() as usize;
            let last_visible = (((scroll_y + viewport_h + overscan_below) / row_pitch).ceil()
                as usize)
                .min(total_blocks.saturating_sub(1));

            for idx in first_visible..=last_visible {
                let id = pruned_doc.blocks.id_at(idx).unwrap();
                let doc_y = idx as f32 * row_pitch;
                let win_rect = [10.0, doc_y + canvas_y, 600.0, row_h];
                let rich_doc_rect = [10.0, doc_y, 600.0, row_h];

                pruned_doc.block_doc_y.insert(id, doc_y);
                pruned_doc.block_rects.insert(id, win_rect);
                pruned_doc.rich_field_doc_rects.insert(id, rich_doc_rect);

                unpruned_doc.block_doc_y.insert(id, doc_y);
                unpruned_doc.block_rects.insert(id, win_rect);
                unpruned_doc.rich_field_doc_rects.insert(id, rich_doc_rect);
            }

            pruned_doc.prune_offscreen_layout_caches(viewport_h);
            max_pruned_block_rects = max_pruned_block_rects.max(pruned_doc.block_rects.len());
            max_pruned_rich_rects =
                max_pruned_rich_rects.max(pruned_doc.rich_field_doc_rects.len());

            scroll_y += 200.0;
        }

        // Unpruned caches accumulate all visited blocks; pruned caches stay bounded near viewport.
        assert_eq!(unpruned_doc.block_rects.len(), total_blocks);
        assert_eq!(unpruned_doc.rich_field_doc_rects.len(), total_blocks);
        assert_eq!(pruned_doc.block_doc_y.len(), total_blocks);
        assert!(
            max_pruned_block_rects <= 180,
            "pruned block_rects peak exceeded bound: {max_pruned_block_rects}"
        );
        assert!(
            max_pruned_rich_rects <= 180,
            "pruned rich_field_doc_rects peak exceeded bound: {max_pruned_rich_rects}"
        );
        assert!(pruned_doc.block_rects.len() * 10 < unpruned_doc.block_rects.len());

        let k = Kit::neutral(false);
        let rich_style = rich_style_for_kit(&k);
        let (sans, mono) = settings::AppearanceSettings::default().font_families();

        // Compare hit_test_doc_point results and measure latency across visible coordinates.
        let iters = 200;
        let t_unpruned = std::time::Instant::now();
        let mut unpruned_results = Vec::with_capacity(iters);
        for step in 0..iters {
            let wy = 20.0 + ((step % 18) as f32) * row_pitch;
            unpruned_results
                .push(unpruned_doc.hit_test_doc_point(80.0, wy, &sans, &mono, rich_style, &k));
        }
        let unpruned_elapsed = t_unpruned.elapsed();

        let t_pruned = std::time::Instant::now();
        let mut pruned_results = Vec::with_capacity(iters);
        for step in 0..iters {
            let wy = 20.0 + ((step % 18) as f32) * row_pitch;
            pruned_results
                .push(pruned_doc.hit_test_doc_point(80.0, wy, &sans, &mono, rich_style, &k));
        }
        let pruned_elapsed = t_pruned.elapsed();

        assert_eq!(pruned_results, unpruned_results);
        eprintln!(
            "hit_test_doc_point ({iters} calls on {total_blocks} blocks): unpruned={} entries in {:?}, pruned={} entries (peak={max_pruned_block_rects}) in {:?}",
            unpruned_doc.block_rects.len(),
            unpruned_elapsed,
            pruned_doc.block_rects.len(),
            pruned_elapsed,
        );
    }

    #[test]
    fn cached_text_stats_handles_empty_documents_in_both_modes() {
        let untitled = OpenDocument::blank();
        assert_eq!(untitled.mode, DocumentMode::Source);
        assert_eq!(
            untitled.text_stats(),
            DocumentTextStats { words: 0, chars: 0 }
        );
        assert_eq!(untitled.text_stats().estimated_reading_minutes(), 0);

        let empty_file = OpenDocument::file(String::new(), PathBuf::from("empty.md"));
        assert_eq!(empty_file.mode, DocumentMode::Preview);
        assert_eq!(
            empty_file.text_stats(),
            DocumentTextStats { words: 0, chars: 0 }
        );
        assert_eq!(empty_file.text_stats().estimated_reading_minutes(), 0);
    }

    #[test]
    fn cached_text_stats_updates_incrementally_across_edits_splices_and_mode_switches() {
        let md = "# 标题\n\nHello world\n\n```rust\nlet x = 1;\n```\n";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("notes.md"));
        assert_eq!(
            doc.blocks.raw_materialization_count(),
            0,
            "initial metadata computation must not materialize raw blocks"
        );
        // "标题" (2) + "Hello world" (2) + "let x = 1;" (3) = 7 words
        assert_eq!(doc.text_stats().words, 7);
        assert_eq!(doc.text_stats().estimated_reading_minutes(), 1);

        // 1. Single-block edit updates cached stats incrementally without materializing other blocks.
        let para_id = doc.blocks.id_at(1).expect("paragraph block id");
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(para_id) {
            edit.text = "你好世界 Rust".to_owned();
        }
        doc.refresh_single_block_metadata(para_id);
        // "标题" (2) + "你好世界 Rust" (5) + "let x = 1;" (3) = 10 words
        assert_eq!(doc.text_stats().words, 10);
        assert_eq!(
            doc.blocks.materialized_count(),
            1,
            "only the edited paragraph should be materialized"
        );
        assert_eq!(
            doc.blocks.raw_materialization_count(),
            0,
            "stats update must not materialize unedited raw blocks"
        );
        let full = compute_block_metadata(&doc.blocks, doc.cached_text_scale);
        assert_eq!(doc.cached_block_text_stats, full.block_text_stats);
        assert_eq!(doc.text_stats(), full.total_text_stats);

        // 2. Block splice (insert + remove) keeps cached stats in sync.
        let inserted_id = doc.alloc_block_id();
        doc.blocks.insert_block(
            2,
            EditorBlock::Rich {
                id: inserted_id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit("新增段落 two words", Vec::new()),
            },
        );
        doc.refresh_block_metadata();
        // +6 words ("新增段落" = 4, "two words" = 2) -> 16 words
        assert_eq!(doc.text_stats().words, 16);
        let full_after_insert = compute_block_metadata(&doc.blocks, doc.cached_text_scale);
        assert_eq!(doc.text_stats(), full_after_insert.total_text_stats);

        doc.blocks.remove_block(2);
        doc.refresh_block_metadata();
        assert_eq!(doc.text_stats().words, 10);
        let full_after_remove = compute_block_metadata(&doc.blocks, doc.cached_text_scale);
        assert_eq!(doc.text_stats(), full_after_remove.total_text_stats);

        // 3. Switch to Source mode, edit source text, and switch back to Preview mode.
        doc.switch_to_source();
        assert_eq!(doc.mode, DocumentMode::Source);
        assert_eq!(doc.text_stats(), count_text_stats(&doc.edit.text));

        doc.edit.text = "纯中文测试 and two English words".to_owned();
        doc.mark_source_modified();
        // "纯中文测试" (5) + "and two English words" (4) = 9 words
        assert_eq!(doc.text_stats().words, 9);

        doc.switch_to_preview();
        assert_eq!(doc.mode, DocumentMode::Preview);
        assert_eq!(doc.text_stats().words, 9);
        assert_eq!(doc.blocks.raw_materialization_count(), 0);
    }
}
