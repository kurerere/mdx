use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(test)]
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::doc_store::{BlockStore, ContentFingerprint, FingerprintSnapshot, ParsedRawBlockSlots};
use crate::document::*;
use crate::error::{AppError, ErrorQueue};
use crate::export::{
    ExportError, ExportFormat, ExportJob, ExportJobKind, ExportNotice, ExportNoticeKind,
    ExportOutcome, ExportWorker, HtmlExportOptions, default_export_file_name, file_path_to_uri,
    render_markdown_to_html_fragment_with_lang, temp_print_html_path,
};
use crate::file_watcher::{FileWatcher, WatcherEvent};
use crate::find_replace::MatchLocation;
use crate::folder_tree::{
    FileDeleteConfirmState, FileNameValidationError, FileTreeContextMenuState,
    FileTreeInlineEditKind, FileTreeInlineEditState, FileTreeOpJob, FileTreeOpKind,
    FileTreeOpOutcome, FileTreeOpRequest, FileTreeOpWorker, FolderScanJob, FolderScanWorker,
    FolderTreeState, MAX_INDEXED_FILES, RecursiveIndexJob, SidebarMode, create_named_file,
    create_named_subfolder, create_new_markdown_file, default_new_file_name,
    default_new_folder_name, filename_stem_byte_len, is_markdown_file, path_matches_or_descends,
    remap_renamed_path, rename_entry, validate_entry_name,
};
use crate::i18n::{
    Language, export_css_fallback_notice, export_in_progress_message, export_pdf_fallback_message,
    export_succeeded_message, print_in_progress_message, print_ready_message, strings,
};
use crate::palette::{CommandPaletteMode, CommandPaletteState};
use crate::session::{
    self, PersistedDocumentMode, PersistedFingerprint, PersistedTab, PersistedTabKind,
    PersistedWindow, RECOVERY_SNAPSHOT_DEBOUNCE_SECS, SESSION_MANIFEST_DEBOUNCE_SECS,
    SESSION_MANIFEST_VERSION, SessionManifest, SessionRecoveryJob, SessionRecoveryWorker,
};
use crate::settings::{self, AppearanceSettings, SettingsDialogState};
use crate::shortcuts::ShortcutConfig;
use crate::ui::outline::*;
use crate::windows::{
    PRIMARY_WINDOW_KEY, TabTearSession, WindowMeta, WindowSlot, initial_window_meta,
};
use crate::worker::{
    SingleThreadWorker, WorkerContext, WorkerFlushHandle, WorkerPolicy, WorkerQueue,
};
use crate::workspace_search::{
    WORKSPACE_SEARCH_DEBOUNCE_SECS, WorkspaceSearchJob, WorkspaceSearchState, WorkspaceSearchWorker,
};
use crate::{default_editor, updater};
#[cfg(all(unix, not(target_os = "macos")))]
use rune::WindowGeometry;
use rune::{CloseResponse, FileDialogOptions, FileDialogResult, QuitResponse, Tx, WindowPlacement};
use rune_kit::shell::{TabDragState, TabReorder};

pub(crate) const MAX_RECENT_FILES: usize = 5;
pub(crate) const MAX_RECENT_FOLDERS: usize = 5;
pub(crate) const TITLEBAR_HEIGHT: f32 = 38.0;
pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;
pub(crate) const DEFAULT_WINDOW_SIZE: (f32, f32) = (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT);
pub(crate) const MIN_WINDOW_SIZE: (f32, f32) = (640.0, 480.0);
pub(crate) const MAX_WINDOW_SIZE: (f32, f32) = (16_384.0, 16_384.0);
pub(crate) const WINDOW_CONFIG_SAVE_DEBOUNCE_SECS: f64 = 0.5;

pub(crate) fn scaled_titlebar_height(text_scale: f32) -> f32 {
    let scale = if text_scale.is_finite() && text_scale > 0.0 {
        text_scale.clamp(
            settings::EFFECTIVE_TEXT_SCALE_MIN,
            settings::EFFECTIVE_TEXT_SCALE_MAX,
        )
    } else {
        1.0
    };
    (TITLEBAR_HEIGHT * scale.max(1.0)).round()
}

pub(crate) fn sanitize_window_size(width: Option<f32>, height: Option<f32>) -> Option<(f32, f32)> {
    let (w, h) = (width?, height?);
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        w.round().clamp(MIN_WINDOW_SIZE.0, MAX_WINDOW_SIZE.0),
        h.round().clamp(MIN_WINDOW_SIZE.1, MAX_WINDOW_SIZE.1),
    ))
}

pub(crate) fn logical_window_size(physical_size: (u32, u32), scale: f64) -> Option<(f32, f32)> {
    if physical_size.0 == 0 || physical_size.1 == 0 {
        return None;
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    sanitize_window_size(
        Some((f64::from(physical_size.0) / scale) as f32),
        Some((f64::from(physical_size.1) / scale) as f32),
    )
}

pub(crate) fn startup_window_config(cfg: Option<&settings::PersistedConfig>) -> ((f32, f32), bool) {
    let size = cfg
        .and_then(|c| sanitize_window_size(c.window_width, c.window_height))
        .unwrap_or(DEFAULT_WINDOW_SIZE);
    let maximized = cfg.is_some_and(|c| c.window_maximized);
    (size, maximized)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn is_wayland_session() -> bool {
    if let Ok(backend) = std::env::var("WINIT_UNIX_BACKEND") {
        if backend.eq_ignore_ascii_case("x11") {
            return false;
        }
        if backend.eq_ignore_ascii_case("wayland") {
            return true;
        }
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

pub(crate) enum TabContent {
    Empty,
    Document(Box<OpenDocument>),
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) content: TabContent,
}

impl Tab {
    pub(crate) fn empty(id: u64) -> Self {
        Self {
            id,
            content: TabContent::Empty,
        }
    }

    pub(crate) fn document(id: u64, doc: OpenDocument) -> Self {
        Self {
            id,
            content: TabContent::Document(Box::new(doc)),
        }
    }

    pub(crate) fn key_id(&self) -> String {
        self.id.to_string()
    }

    pub(crate) fn title(&self, lang: Language) -> String {
        match &self.content {
            TabContent::Empty => strings(lang).new_tab.to_owned(),
            TabContent::Document(doc) => doc.title(lang),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        matches!(self.content, TabContent::Empty)
    }

    pub(crate) fn as_document(&self) -> Option<&OpenDocument> {
        match &self.content {
            TabContent::Empty => None,
            TabContent::Document(doc) => Some(doc),
        }
    }

    pub(crate) fn as_document_mut(&mut self) -> Option<&mut OpenDocument> {
        match &mut self.content {
            TabContent::Empty => None,
            TabContent::Document(doc) => Some(doc),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TabContextMenuState {
    pub(crate) tab_id: u64,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct OutlineDragState {
    pub(crate) start_width: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum ActivePane {
    #[default]
    Primary,
    Secondary,
}

impl ActivePane {
    #[inline]
    pub(crate) const fn key_tag(self) -> &'static str {
        match self {
            Self::Primary => "p",
            Self::Secondary => "s",
        }
    }

    #[inline]
    pub(crate) const fn other(self) -> Self {
        match self {
            Self::Primary => Self::Secondary,
            Self::Secondary => Self::Primary,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitDragTarget {
    SingleDoc,
    DualPane,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SplitDragState {
    pub(crate) target: SplitDragTarget,
    pub(crate) start_ratio: f32,
    pub(crate) start_source_w: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayKind {
    CommandPalette,
    TabContextMenu,
    SpellcheckContextMenu,
    FileTreeContextMenu,
    FileDeleteConfirm,
    FilesMenu,
    CodeLangPicker,
    AlertPicker,
    BlockMenu,
    FormatBlockPicker,
    LinkPopover,
    WikiLinkAutocomplete,
    OutlineMinimap,
    FindReplace,
    Settings,
    UnsavedConfirm,
    SaveConflict,
    RecoveryPrompt,
    UpdaterDialog,
    UpdaterChangelog,
}

pub(crate) const MAX_CONFLICT_DIFF_BYTES: usize = 256 * 1024;
pub(crate) const MAX_CONFLICT_DIFF_INPUT_LINES: usize = 2_000;
pub(crate) const MAX_CONFLICT_DIFF_ROWS: usize = 400;
const CONFLICT_DIFF_CONTEXT_LINES: usize = 3;
const MAX_CONFLICT_LCS_CELLS: usize = 250_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConflictDiskContent {
    Utf8 { text: String, truncated: bool },
    NonUtf8,
    Unreadable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SaveConflictDiffView {
    #[default]
    Unified,
    SideBySide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveConflictDiffRowKind {
    Context,
    Removed,
    Added,
    Separator { skipped_lines: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SaveConflictDiffRow {
    pub(crate) kind: SaveConflictDiffRowKind,
    pub(crate) disk_line: Option<usize>,
    pub(crate) memory_line: Option<usize>,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SideBySideDiffRow {
    pub(crate) separator_skipped: Option<usize>,
    pub(crate) disk_line: Option<usize>,
    pub(crate) disk_text: Option<String>,
    pub(crate) disk_removed: bool,
    pub(crate) memory_line: Option<usize>,
    pub(crate) memory_text: Option<String>,
    pub(crate) memory_added: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveConflictDiffFallback {
    NonUtf8,
    Unreadable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SaveConflictDiff {
    pub(crate) rows: Vec<SaveConflictDiffRow>,
    pub(crate) added_lines: usize,
    pub(crate) removed_lines: usize,
    pub(crate) truncated: bool,
    pub(crate) fallback: Option<SaveConflictDiffFallback>,
}

#[cfg(test)]
thread_local! {
    static SAVE_CONFLICT_DIFF_COMPUTE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn save_conflict_diff_compute_count_on_current_thread() -> usize {
    SAVE_CONFLICT_DIFF_COMPUTE_COUNT.with(std::cell::Cell::get)
}

impl SaveConflictDiff {
    pub(crate) fn compute(disk: Option<&ConflictDiskContent>, memory_text: &str) -> Self {
        #[cfg(test)]
        SAVE_CONFLICT_DIFF_COMPUTE_COUNT.with(|c| c.set(c.get() + 1));
        let Some(disk) = disk else {
            return Self {
                fallback: Some(SaveConflictDiffFallback::Unreadable),
                ..Self::default()
            };
        };
        let (disk_text, mut truncated) = match disk {
            ConflictDiskContent::Utf8 { text, truncated } => (text.as_str(), *truncated),
            ConflictDiskContent::NonUtf8 => {
                return Self {
                    fallback: Some(SaveConflictDiffFallback::NonUtf8),
                    ..Self::default()
                };
            }
            ConflictDiskContent::Unreadable => {
                return Self {
                    fallback: Some(SaveConflictDiffFallback::Unreadable),
                    ..Self::default()
                };
            }
        };

        let mut disk_lines: Vec<&str> = split_diff_lines(disk_text);
        let mut memory_lines: Vec<&str> = split_diff_lines(memory_text);
        if disk_lines.len() > MAX_CONFLICT_DIFF_INPUT_LINES {
            disk_lines.truncate(MAX_CONFLICT_DIFF_INPUT_LINES);
            truncated = true;
        }
        if memory_lines.len() > MAX_CONFLICT_DIFF_INPUT_LINES {
            memory_lines.truncate(MAX_CONFLICT_DIFF_INPUT_LINES);
            truncated = true;
        }

        let (raw_ops, lcs_truncated) = diff_lines_ops(&disk_lines, &memory_lines);
        truncated |= lcs_truncated;

        let mut added_lines = 0usize;
        let mut removed_lines = 0usize;
        for row in &raw_ops {
            match row.kind {
                SaveConflictDiffRowKind::Added => added_lines += 1,
                SaveConflictDiffRowKind::Removed => removed_lines += 1,
                SaveConflictDiffRowKind::Context | SaveConflictDiffRowKind::Separator { .. } => {}
            }
        }

        if added_lines == 0 && removed_lines == 0 {
            return Self {
                rows: Vec::new(),
                added_lines: 0,
                removed_lines: 0,
                truncated,
                fallback: None,
            };
        }

        let collapsed = collapse_diff_context(&raw_ops, CONFLICT_DIFF_CONTEXT_LINES);
        let mut rows = collapsed;
        if rows.len() > MAX_CONFLICT_DIFF_ROWS {
            rows.truncate(MAX_CONFLICT_DIFF_ROWS);
            truncated = true;
        }

        Self {
            rows,
            added_lines,
            removed_lines,
            truncated,
            fallback: None,
        }
    }

    pub(crate) fn side_by_side_rows(&self) -> Vec<SideBySideDiffRow> {
        let mut out = Vec::with_capacity(self.rows.len());
        let mut idx = 0usize;
        while idx < self.rows.len() {
            match self.rows[idx].kind {
                SaveConflictDiffRowKind::Separator { skipped_lines } => {
                    out.push(SideBySideDiffRow {
                        separator_skipped: Some(skipped_lines),
                        disk_line: None,
                        disk_text: None,
                        disk_removed: false,
                        memory_line: None,
                        memory_text: None,
                        memory_added: false,
                    });
                    idx += 1;
                }
                SaveConflictDiffRowKind::Context => {
                    let row = &self.rows[idx];
                    out.push(SideBySideDiffRow {
                        separator_skipped: None,
                        disk_line: row.disk_line,
                        disk_text: Some(row.text.clone()),
                        disk_removed: false,
                        memory_line: row.memory_line,
                        memory_text: Some(row.text.clone()),
                        memory_added: false,
                    });
                    idx += 1;
                }
                SaveConflictDiffRowKind::Removed | SaveConflictDiffRowKind::Added => {
                    let mut removed = Vec::new();
                    let mut added = Vec::new();
                    while idx < self.rows.len()
                        && matches!(
                            self.rows[idx].kind,
                            SaveConflictDiffRowKind::Removed | SaveConflictDiffRowKind::Added
                        )
                    {
                        match self.rows[idx].kind {
                            SaveConflictDiffRowKind::Removed => removed.push(&self.rows[idx]),
                            SaveConflictDiffRowKind::Added => added.push(&self.rows[idx]),
                            _ => unreachable!(),
                        }
                        idx += 1;
                    }
                    let count = removed.len().max(added.len());
                    for pair_idx in 0..count {
                        let left = removed.get(pair_idx).copied();
                        let right = added.get(pair_idx).copied();
                        out.push(SideBySideDiffRow {
                            separator_skipped: None,
                            disk_line: left.and_then(|r| r.disk_line),
                            disk_text: left.map(|r| r.text.clone()),
                            disk_removed: left.is_some(),
                            memory_line: right.and_then(|r| r.memory_line),
                            memory_text: right.map(|r| r.text.clone()),
                            memory_added: right.is_some(),
                        });
                    }
                }
            }
        }
        out
    }
}

fn split_diff_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn diff_lines_ops(disk: &[&str], memory: &[&str]) -> (Vec<SaveConflictDiffRow>, bool) {
    let mut prefix = 0usize;
    let min_len = disk.len().min(memory.len());
    while prefix < min_len && disk[prefix] == memory[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (disk.len() - prefix)
        && suffix < (memory.len() - prefix)
        && disk[disk.len() - 1 - suffix] == memory[memory.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut rows = Vec::with_capacity(disk.len().max(memory.len()));
    for (i, line) in disk[..prefix].iter().enumerate() {
        rows.push(SaveConflictDiffRow {
            kind: SaveConflictDiffRowKind::Context,
            disk_line: Some(i + 1),
            memory_line: Some(i + 1),
            text: (*line).to_owned(),
        });
    }

    let mid_disk = &disk[prefix..disk.len() - suffix];
    let mid_mem = &memory[prefix..memory.len() - suffix];
    let mut truncated = false;

    if !mid_disk.is_empty() || !mid_mem.is_empty() {
        if mid_disk.len().saturating_mul(mid_mem.len()) <= MAX_CONFLICT_LCS_CELLS {
            let m = mid_disk.len();
            let n = mid_mem.len();
            let cols = n + 1;
            let mut dp = vec![0u32; (m + 1) * cols];
            for i in (0..m).rev() {
                for j in (0..n).rev() {
                    dp[i * cols + j] = if mid_disk[i] == mid_mem[j] {
                        dp[(i + 1) * cols + (j + 1)] + 1
                    } else {
                        dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                    };
                }
            }
            let mut i = 0usize;
            let mut j = 0usize;
            while i < m && j < n {
                if mid_disk[i] == mid_mem[j] {
                    rows.push(SaveConflictDiffRow {
                        kind: SaveConflictDiffRowKind::Context,
                        disk_line: Some(prefix + i + 1),
                        memory_line: Some(prefix + j + 1),
                        text: mid_disk[i].to_owned(),
                    });
                    i += 1;
                    j += 1;
                } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                    rows.push(SaveConflictDiffRow {
                        kind: SaveConflictDiffRowKind::Removed,
                        disk_line: Some(prefix + i + 1),
                        memory_line: None,
                        text: mid_disk[i].to_owned(),
                    });
                    i += 1;
                } else {
                    rows.push(SaveConflictDiffRow {
                        kind: SaveConflictDiffRowKind::Added,
                        disk_line: None,
                        memory_line: Some(prefix + j + 1),
                        text: mid_mem[j].to_owned(),
                    });
                    j += 1;
                }
            }
            while i < m {
                rows.push(SaveConflictDiffRow {
                    kind: SaveConflictDiffRowKind::Removed,
                    disk_line: Some(prefix + i + 1),
                    memory_line: None,
                    text: mid_disk[i].to_owned(),
                });
                i += 1;
            }
            while j < n {
                rows.push(SaveConflictDiffRow {
                    kind: SaveConflictDiffRowKind::Added,
                    disk_line: None,
                    memory_line: Some(prefix + j + 1),
                    text: mid_mem[j].to_owned(),
                });
                j += 1;
            }
        } else {
            // Bounded fallback for very large rewrites to avoid O(m*n) memory/time spikes.
            truncated = true;
            let limit = MAX_CONFLICT_DIFF_ROWS / 2;
            for (i, line) in mid_disk.iter().take(limit).enumerate() {
                rows.push(SaveConflictDiffRow {
                    kind: SaveConflictDiffRowKind::Removed,
                    disk_line: Some(prefix + i + 1),
                    memory_line: None,
                    text: (*line).to_owned(),
                });
            }
            for (j, line) in mid_mem.iter().take(limit).enumerate() {
                rows.push(SaveConflictDiffRow {
                    kind: SaveConflictDiffRowKind::Added,
                    disk_line: None,
                    memory_line: Some(prefix + j + 1),
                    text: (*line).to_owned(),
                });
            }
        }
    }

    let disk_suffix_start = disk.len() - suffix;
    let mem_suffix_start = memory.len() - suffix;
    for s in 0..suffix {
        rows.push(SaveConflictDiffRow {
            kind: SaveConflictDiffRowKind::Context,
            disk_line: Some(disk_suffix_start + s + 1),
            memory_line: Some(mem_suffix_start + s + 1),
            text: disk[disk_suffix_start + s].to_owned(),
        });
    }

    (rows, truncated)
}

fn collapse_diff_context(rows: &[SaveConflictDiffRow], context: usize) -> Vec<SaveConflictDiffRow> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut keep = vec![false; rows.len()];
    for (idx, row) in rows.iter().enumerate() {
        if !matches!(row.kind, SaveConflictDiffRowKind::Context) {
            let start = idx.saturating_sub(context);
            let end = (idx + context + 1).min(rows.len());
            for slot in &mut keep[start..end] {
                *slot = true;
            }
        }
    }

    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < rows.len() {
        if keep[idx] {
            out.push(rows[idx].clone());
            idx += 1;
        } else {
            let start = idx;
            while idx < rows.len() && !keep[idx] {
                idx += 1;
            }
            let skipped = idx - start;
            if skipped == 1 {
                out.push(rows[start].clone());
            } else {
                out.push(SaveConflictDiffRow {
                    kind: SaveConflictDiffRowKind::Separator {
                        skipped_lines: skipped,
                    },
                    disk_line: None,
                    memory_line: None,
                    text: String::new(),
                });
            }
        }
    }
    out
}

pub(crate) fn read_bounded_conflict_disk_content(path: &Path) -> ConflictDiskContent {
    let Ok(file) = std::fs::File::open(path) else {
        return ConflictDiskContent::Unreadable;
    };
    let mut buf = Vec::new();
    let cap = (MAX_CONFLICT_DIFF_BYTES as u64).saturating_add(1);
    if file.take(cap).read_to_end(&mut buf).is_err() {
        return ConflictDiskContent::Unreadable;
    }
    let truncated = buf.len() > MAX_CONFLICT_DIFF_BYTES;
    if truncated {
        buf.truncate(MAX_CONFLICT_DIFF_BYTES);
    }
    match String::from_utf8(buf) {
        Ok(text) => ConflictDiskContent::Utf8 { text, truncated },
        Err(err) => {
            let valid_up_to = err.utf8_error().valid_up_to();
            let bytes = err.into_bytes();
            // If truncated mid-UTF-8-sequence at the byte cap, trim the trailing incomplete bytes.
            if truncated
                && bytes.len().saturating_sub(valid_up_to) < 4
                && let Ok(text) = String::from_utf8(bytes[..valid_up_to].to_vec())
            {
                return ConflictDiskContent::Utf8 {
                    text,
                    truncated: true,
                };
            }
            ConflictDiskContent::NonUtf8
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SaveConflictDialogState {
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) diff: SaveConflictDiff,
    pub(crate) view_mode: SaveConflictDiffView,
}

impl SaveConflictDialogState {
    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn new(
        tab_id: u64,
        path: PathBuf,
        disk_content: Option<&ConflictDiskContent>,
        memory_text: &str,
    ) -> Self {
        Self::with_diff(
            tab_id,
            path,
            SaveConflictDiff::compute(disk_content, memory_text),
        )
    }

    pub(crate) fn with_diff(tab_id: u64, path: PathBuf, diff: SaveConflictDiff) -> Self {
        Self {
            tab_id,
            path,
            diff,
            view_mode: SaveConflictDiffView::Unified,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilesMenuKind {
    RecentFolders,
    NewTemplate,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FilesMenuState {
    pub(crate) kind: FilesMenuKind,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OverlayFocusEntry {
    pub(crate) kind: OverlayKind,
    pub(crate) trigger_key: String,
    pub(crate) keyboard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnsavedConfirmAction {
    CloseTab(u64),
    CloseOtherTabs(u64),
    CloseTabsToLeft(u64),
    CloseTabsToRight(u64),
    CloseWindow,
    QuitApp,
    RestartForUpdate,
    ReloadTab(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigLoadIssue {
    Corrupt,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfigAlert {
    SaveFailed {
        error: String,
    },
    StartupLoadFailed {
        issue: ConfigLoadIssue,
        error: String,
        backup_path: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingAfterSave {
    pub(crate) action: UnsavedConfirmAction,
    pub(crate) waiting_saves: BTreeMap<u64, u64>,
    pub(crate) awaiting_save_as: bool,
    pub(crate) paused_for_conflict: bool,
}

impl PendingAfterSave {
    pub(crate) fn is_ready_to_advance(&self) -> bool {
        self.waiting_saves.is_empty() && !self.awaiting_save_as && !self.paused_for_conflict
    }
}

pub(crate) const TAB_SAVED_BADGE_SECS: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SavedBadgeState {
    pub(crate) edit_rev: u64,
    pub(crate) clear_at: Option<f64>,
}

#[derive(Default)]
pub(crate) struct IoActivityState {
    pub(crate) open_by_window: BTreeMap<String, usize>,
    pub(crate) reload_by_tab: BTreeMap<u64, usize>,
    pub(crate) save_by_tab: BTreeMap<u64, usize>,
    pub(crate) image_save_by_tab: BTreeMap<u64, usize>,
    pub(crate) export_by_tab: BTreeMap<(u64, ExportJobKind), usize>,
    pub(crate) saved_badge_by_tab: BTreeMap<u64, SavedBadgeState>,
}

impl IoActivityState {
    fn inc_window(map: &mut BTreeMap<String, usize>, key: &str) {
        *map.entry(key.to_owned()).or_insert(0) += 1;
    }

    fn dec_window(map: &mut BTreeMap<String, usize>, key: &str) -> bool {
        let Some(count) = map.get_mut(key) else {
            return false;
        };
        if *count <= 1 {
            map.remove(key);
            true
        } else {
            *count -= 1;
            false
        }
    }

    fn inc_tab(map: &mut BTreeMap<u64, usize>, tab_id: u64) {
        *map.entry(tab_id).or_insert(0) += 1;
    }

    fn dec_tab(map: &mut BTreeMap<u64, usize>, tab_id: u64) -> bool {
        let Some(count) = map.get_mut(&tab_id) else {
            return false;
        };
        if *count <= 1 {
            map.remove(&tab_id);
            true
        } else {
            *count -= 1;
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveryConflict {
    pub(crate) window_key: String,
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) draft_id: String,
    pub(crate) recovered_contents: String,
    pub(crate) disk_fingerprint: ContentFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveredTabRef {
    pub(crate) window_key: String,
    pub(crate) tab_id: u64,
    pub(crate) draft_id: String,
    pub(crate) is_untitled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveryPromptState {
    pub(crate) recovered_tabs: Vec<RecoveredTabRef>,
    pub(crate) conflicts: Vec<RecoveryConflict>,
    pub(crate) confirming_discard: bool,
}

impl RecoveryPromptState {
    pub(crate) fn untitled_count(&self) -> usize {
        self.recovered_tabs.iter().filter(|t| t.is_untitled).count()
    }

    pub(crate) fn clean_file_count(&self) -> usize {
        self.recovered_tabs
            .iter()
            .filter(|t| !t.is_untitled)
            .count()
    }

    pub(crate) fn conflict_names(&self) -> Vec<String> {
        self.conflicts.iter().map(|c| file_name(&c.path)).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSearchMatchTarget {
    pub(crate) byte_offset: usize,
    pub(crate) match_idx: usize,
    pub(crate) query: String,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) use_regex: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingDocumentNavigationTarget {
    SearchMatch(PendingSearchMatchTarget),
    BacklinkOffset { byte_offset: usize },
    Heading { heading: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingDocumentNavigation {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) target: PendingDocumentNavigationTarget,
}

pub(crate) struct State {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) secondary_tab_id: Option<u64>,
    pub(crate) focused_pane: ActivePane,
    pub(crate) doc_split_ratio: f32,
    pub(crate) next_tab_id: u64,
    pub(crate) tab_drag: TabDragState,
    pub(crate) tab_context_menu: Option<TabContextMenuState>,
    pub(crate) spellcheck_menu: Option<crate::spellcheck::SpellcheckContextMenuState>,
    pub(crate) spellcheck_status: Option<crate::spellcheck::SpellcheckStatusEvent>,
    pub(crate) spellcheck_status_clear_at: Option<f64>,
    pub(crate) files_menu: Option<FilesMenuState>,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_mode: SidebarMode,
    pub(crate) folder_tree: FolderTreeState,
    pub(crate) file_tree_context_menu: Option<FileTreeContextMenuState>,
    pub(crate) file_tree_inline_edit: Option<FileTreeInlineEditState>,
    pub(crate) file_delete_confirm: Option<FileDeleteConfirmState>,
    pub(crate) workspace_search: WorkspaceSearchState,
    pub(crate) pending_navigation: Option<PendingDocumentNavigation>,
    pub(crate) outline_width: f32,
    pub(crate) outline_drag: Option<OutlineDragState>,
    pub(crate) split_ratio: f32,
    pub(crate) split_drag: Option<SplitDragState>,
    pub(crate) outline_minimap_open: bool,
    pub(crate) outline_minimap_hovered: bool,
    pub(crate) outline_minimap_dismissed_while_hovered: bool,
    pub(crate) overlay_focus_stack: Vec<OverlayFocusEntry>,
    pub(crate) recent: Vec<PathBuf>,
    pub(crate) recent_folders: Vec<PathBuf>,
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) internal_watcher_paths_config: Option<PathBuf>,
    pub(crate) internal_watcher_paths: Vec<PathBuf>,
    pub(crate) last_persisted_config: Option<settings::PersistedConfig>,
    pub(crate) pending_persisted_config: Option<settings::PersistedConfig>,
    pub(crate) config_writer: settings::ConfigWriter,
    pub(crate) config_alert: Option<ConfigAlert>,
    pub(crate) config_alert_details_expanded: bool,
    pub(crate) copy_status: crate::ui::CopyStatusTracker,
    pub(crate) window_size: Option<(f32, f32)>,
    pub(crate) window_maximized: bool,
    pub(crate) window_config_save_at: Option<f64>,
    pub(crate) last_seen_version: Option<String>,
    pub(crate) pending_changelog: Option<updater::PendingChangelog>,
    pub(crate) unsaved_confirm: Option<UnsavedConfirmAction>,
    pub(crate) save_conflict: Option<SaveConflictDialogState>,
    pub(crate) pending_after_save: Option<PendingAfterSave>,
    pub(crate) appearance: AppearanceSettings,
    pub(crate) focus_mode: bool,
    pub(crate) typewriter_mode: bool,
    pub(crate) auto_save_enabled: bool,
    pub(crate) auto_save_interval_secs: u64,
    pub(crate) restore_session_on_startup: bool,
    pub(crate) auto_pair_enabled: bool,
    pub(crate) spellcheck_enabled: bool,
    pub(crate) spellcheck_language: String,
    pub(crate) custom_dictionary_words: Vec<String>,
    pub(crate) spellcheck_settings_epoch: u64,
    pub(crate) next_spellcheck_suggest_id: u64,
    pub(crate) auto_update_links_on_rename: bool,
    pub(crate) attachments: settings::AttachmentSettings,
    pub(crate) last_system_text_scale: AtomicU32,
    pub(crate) last_system_dark: AtomicBool,
    pub(crate) last_body_width: AtomicU32,
    pub(crate) shortcuts: ShortcutConfig,
    pub(crate) settings: Option<SettingsDialogState>,
    pub(crate) command_palette: Option<CommandPaletteState>,
    pub(crate) default_editor_backend: Arc<dyn default_editor::DefaultEditorBackend>,
    pub(crate) default_editor_worker: default_editor::DefaultEditorWorker,
    pub(crate) default_editor_last_status: Option<default_editor::DefaultEditorStatus>,
    pub(crate) updater: updater::UpdaterState,
    pub(crate) drag_over: bool,
    pub(crate) errors: ErrorQueue,
    pub(crate) export_notice: Option<ExportNotice>,
    pub(crate) link_rewrite_notice: Option<crate::link_rewrite::LinkRewriteNotice>,
    pub(crate) link_rewrite_undo: Option<crate::link_rewrite::LinkRewriteUndoBatch>,
    pub(crate) next_link_rewrite_batch_id: u64,
    pub(crate) loaded_window: String,
    pub(crate) other_windows: BTreeMap<String, WindowSlot>,
    pub(crate) window_meta: BTreeMap<String, WindowMeta>,
    pub(crate) pending_remove_windows: Vec<String>,
    pub(crate) next_window_id: u64,
    pub(crate) next_focus_seq: u64,
    pub(crate) tab_tear: Option<TabTearSession>,
    pub(crate) primary_handle: Option<rune::AppHandle<State>>,
    pub(crate) dirty_worker: DirtyReconcileWorker,
    pub(crate) split_preview_worker: SplitPreviewWorker,
    pub(crate) doc_io_worker: DocumentIoWorker,
    pub(crate) doc_save_worker: DocumentSaveWorker,
    pub(crate) export_worker: ExportWorker,
    pub(crate) image_save_worker: ImageSaveWorker,
    pub(crate) image_loader: crate::image_loader::ImageLoader,
    pub(crate) mermaid_worker: crate::mermaid::MermaidWorker,
    pub(crate) spellcheck_worker: crate::spellcheck::SpellcheckWorker,
    pub(crate) session_worker: SessionRecoveryWorker,
    pub(crate) startup_restore_worker: StartupRestoreWorker,
    pub(crate) startup_restore: Option<StartupRestoreState>,
    pub(crate) session_manifest_dirty: bool,
    pub(crate) session_manifest_save_at: Option<f64>,
    pub(crate) last_persisted_session: Option<SessionManifest>,
    pub(crate) last_closed_session: Option<SessionManifest>,
    pub(crate) recovery_prompt: Option<RecoveryPromptState>,
    pub(crate) folder_scan_worker: FolderScanWorker,
    pub(crate) file_tree_op_worker: FileTreeOpWorker,
    pub(crate) workspace_search_worker: WorkspaceSearchWorker,
    pub(crate) link_index_worker: crate::wikilink::LinkIndexWorker,
    pub(crate) link_rewrite_worker: crate::link_rewrite::LinkRewriteWorker,
    pub(crate) file_watcher: FileWatcher,
    pub(crate) next_open_batch_id: u64,
    pub(crate) pending_open_batches: BTreeMap<u64, OpenBatchState>,
    pub(crate) io_activity: IoActivityState,
    #[cfg(test)]
    pub(crate) force_async_doc_io: bool,
}

pub(crate) struct DirtyReconcileJob {
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) generation: u64,
    pub(crate) snapshot: Arc<FingerprintSnapshot>,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirtyReconcileResult {
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) generation: u64,
    pub(crate) fingerprint: ContentFingerprint,
}

pub(crate) struct DirtyReconcilePolicy;

impl WorkerPolicy for DirtyReconcilePolicy {
    type Queue = BTreeMap<u64, DirtyReconcileJob>;
    type Job = DirtyReconcileJob;
    type EnqueueOutput = ();
    type Result = DirtyReconcileResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-dirty-reconcile";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = false;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        queue.insert(job.tab_id, job);
    }
    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        let fingerprint = job.snapshot.compute();
        Some((
            DirtyReconcileResult {
                tab_id: job.tab_id,
                edit_rev: job.edit_rev,
                generation: job.generation,
                fingerprint,
            },
            job.wake_handle,
        ))
    }
    fn should_record_result(queue: &Self::Queue, result: &Self::Result) -> bool {
        !queue.contains_key(&result.tab_id)
    }
    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _tx| s.apply_completed_dirty_reconciles());
        }
    }
}

pub(crate) type DirtyReconcileWorker = SingleThreadWorker<DirtyReconcilePolicy>;

pub(crate) struct SplitPreviewJob {
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) generation: u64,
    pub(crate) source: String,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct SplitPreviewResult {
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) generation: u64,
    pub(crate) parsed: ParsedRawBlockSlots,
}

pub(crate) struct SplitPreviewPolicy;

impl WorkerPolicy for SplitPreviewPolicy {
    type Queue = BTreeMap<u64, SplitPreviewJob>;
    type Job = SplitPreviewJob;
    type EnqueueOutput = ();
    type Result = SplitPreviewResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-split-preview";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = false;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        queue.insert(job.tab_id, job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        let parsed = BlockStore::parse_raw_for_reconcile(job.source);
        Some((
            SplitPreviewResult {
                tab_id: job.tab_id,
                edit_rev: job.edit_rev,
                generation: job.generation,
                parsed,
            },
            job.wake_handle,
        ))
    }

    fn should_record_result(queue: &Self::Queue, result: &Self::Result) -> bool {
        !queue.contains_key(&result.tab_id)
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _tx| s.apply_completed_split_previews());
        }
    }
}

pub(crate) type SplitPreviewWorker = SingleThreadWorker<SplitPreviewPolicy>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenPersistPolicy {
    None,
    Immediate,
    Batch(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenScope {
    Window,
    AcrossWindows,
}

#[derive(Default)]
pub(crate) struct OpenBatchState {
    pub(crate) remaining: usize,
    pub(crate) loaded_any: bool,
}

pub(crate) enum DocumentIoJob {
    Open {
        path: PathBuf,
        window_key: String,
        scope: OpenScope,
        persist: OpenPersistPolicy,
        text_scale: f32,
        wake_handle: Option<rune::AppHandle<State>>,
    },
    Reload {
        tab_id: u64,
        path: PathBuf,
        expected_mode: DocumentMode,
        expected_edit_rev: u64,
        start_block_id: u64,
        text_scale: f32,
        generation: u64,
        manual: bool,
        wake_handle: Option<rune::AppHandle<State>>,
    },
    CheckFreshness {
        tab_id: u64,
        path: PathBuf,
        expected_fingerprint: ContentFingerprint,
        expected_disk_metadata: Option<DiskMetadata>,
        reload_gen: u64,
        wake_handle: Option<rune::AppHandle<State>>,
    },
    ComputeConflictDiff {
        tab_id: u64,
        path: PathBuf,
        snapshot: Arc<FingerprintSnapshot>,
        wake_handle: Option<rune::AppHandle<State>>,
    },
    DropRetired(Box<RetiredReloadData>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FreshnessStatus {
    Unchanged {
        disk_metadata: DiskMetadata,
    },
    Changed {
        disk_fingerprint: ContentFingerprint,
        disk_metadata: DiskMetadata,
    },
}

pub(crate) enum DocumentIoResult {
    Open {
        path: PathBuf,
        window_key: String,
        scope: OpenScope,
        persist: OpenPersistPolicy,
        outcome: std::io::Result<Box<OpenDocument>>,
    },
    Reload {
        tab_id: u64,
        path: PathBuf,
        canonical_path: Option<PathBuf>,
        expected_mode: DocumentMode,
        expected_edit_rev: u64,
        generation: u64,
        manual: bool,
        outcome: std::io::Result<Box<PreparedReload>>,
    },
    Freshness {
        tab_id: u64,
        path: PathBuf,
        reload_gen: u64,
        status: FreshnessStatus,
    },
    ConflictDiff {
        tab_id: u64,
        path: PathBuf,
        diff: SaveConflictDiff,
    },
}

#[derive(Default)]
pub(crate) struct DocumentIoQueue {
    high_priority: VecDeque<DocumentIoJob>,
    low_priority: VecDeque<DocumentIoJob>,
}

impl WorkerQueue<DocumentIoJob> for DocumentIoQueue {
    fn pop_next(&mut self) -> Option<DocumentIoJob> {
        self.high_priority
            .pop_front()
            .or_else(|| self.low_priority.pop_front())
    }

    fn is_empty(&self) -> bool {
        self.high_priority.is_empty() && self.low_priority.is_empty()
    }

    fn clear_pending(&mut self) {
        self.high_priority.clear();
        self.low_priority.clear();
    }
}

pub(crate) struct DocumentIoPolicy;

impl WorkerPolicy for DocumentIoPolicy {
    type Queue = DocumentIoQueue;
    type Job = DocumentIoJob;
    type EnqueueOutput = ();
    type Result = DocumentIoResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-doc-io";
    const CLEAR_PENDING_ON_DROP: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        match &job {
            DocumentIoJob::Open { .. } | DocumentIoJob::Reload { .. } => {
                queue.high_priority.push_back(job);
            }
            DocumentIoJob::ComputeConflictDiff { tab_id, .. } => {
                let target_tab_id = *tab_id;
                queue.high_priority.retain(|existing| {
                    !matches!(
                        existing,
                        DocumentIoJob::ComputeConflictDiff { tab_id, .. }
                            if *tab_id == target_tab_id
                    )
                });
                queue.high_priority.push_back(job);
            }
            DocumentIoJob::CheckFreshness { tab_id, .. } => {
                let target_tab_id = *tab_id;
                queue.low_priority.retain(|existing| {
                    !matches!(
                        existing,
                        DocumentIoJob::CheckFreshness { tab_id, .. } if *tab_id == target_tab_id
                    )
                });
                queue.low_priority.push_back(job);
            }
            DocumentIoJob::DropRetired(_) => {
                queue.low_priority.push_back(job);
            }
        }
    }
    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        execute_document_io_job(job)
    }
    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, tx| s.apply_completed_document_io(tx));
        }
    }
}

pub(crate) type DocumentIoWorker = SingleThreadWorker<DocumentIoPolicy>;

pub(crate) fn execute_document_io_job(
    job: DocumentIoJob,
) -> Option<(DocumentIoResult, Option<rune::AppHandle<State>>)> {
    match job {
        DocumentIoJob::Open {
            path,
            window_key,
            scope,
            persist,
            text_scale,
            wake_handle,
        } => {
            let outcome = std::fs::read_to_string(&path).map(|contents| {
                let canonical_path = crate::windows::canonicalize_path(&path);
                let disk_metadata = DiskMetadata::read_path(&path);
                Box::new(
                    OpenDocument::file_with_canonical_path(
                        contents,
                        path.clone(),
                        canonical_path,
                        text_scale,
                    )
                    .with_disk_metadata(disk_metadata),
                )
            });
            Some((
                DocumentIoResult::Open {
                    path,
                    window_key,
                    scope,
                    persist,
                    outcome,
                },
                wake_handle,
            ))
        }
        DocumentIoJob::Reload {
            tab_id,
            path,
            expected_mode,
            expected_edit_rev,
            start_block_id,
            text_scale,
            generation,
            manual,
            wake_handle,
        } => {
            let canonical_path = crate::windows::canonicalize_path(&path);
            let outcome = std::fs::read_to_string(&path).map(|contents| {
                let disk_metadata = DiskMetadata::read_path(&path);
                Box::new(
                    PreparedReload::from_contents(
                        contents,
                        expected_mode,
                        start_block_id,
                        text_scale,
                    )
                    .with_disk_metadata(disk_metadata),
                )
            });
            Some((
                DocumentIoResult::Reload {
                    tab_id,
                    path,
                    canonical_path,
                    expected_mode,
                    expected_edit_rev,
                    generation,
                    manual,
                    outcome,
                },
                wake_handle,
            ))
        }
        DocumentIoJob::CheckFreshness {
            tab_id,
            path,
            expected_fingerprint,
            expected_disk_metadata,
            reload_gen,
            wake_handle,
        } => {
            let target_path =
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    crate::windows::canonicalize_path(&path).unwrap_or_else(|| path.clone())
                } else {
                    path.clone()
                };
            match check_disk_fingerprint_or_metadata(&target_path, expected_disk_metadata) {
                Ok(DiskFingerprintCheck::UnchangedMetadata(disk_metadata)) => Some((
                    DocumentIoResult::Freshness {
                        tab_id,
                        path,
                        reload_gen,
                        status: FreshnessStatus::Unchanged { disk_metadata },
                    },
                    wake_handle,
                )),
                Ok(DiskFingerprintCheck::Hashed {
                    fingerprint: disk_fingerprint,
                    metadata: disk_metadata,
                }) => {
                    let status = if disk_fingerprint == expected_fingerprint {
                        FreshnessStatus::Unchanged { disk_metadata }
                    } else {
                        FreshnessStatus::Changed {
                            disk_fingerprint,
                            disk_metadata,
                        }
                    };
                    Some((
                        DocumentIoResult::Freshness {
                            tab_id,
                            path,
                            reload_gen,
                            status,
                        },
                        wake_handle,
                    ))
                }
                Ok(DiskFingerprintCheck::Missing) | Err(_) => None,
            }
        }
        DocumentIoJob::ComputeConflictDiff {
            tab_id,
            path,
            snapshot,
            wake_handle,
        } => {
            let target_path =
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    crate::windows::canonicalize_path(&path).unwrap_or_else(|| path.clone())
                } else {
                    path.clone()
                };
            let disk_content = read_bounded_conflict_disk_content(&target_path);
            let memory_text = snapshot.markdown_text();
            let diff = SaveConflictDiff::compute(Some(&disk_content), &memory_text);
            Some((
                DocumentIoResult::ConflictDiff { tab_id, path, diff },
                wake_handle,
            ))
        }
        DocumentIoJob::DropRetired(retired) => {
            drop(retired);
            None
        }
    }
}

pub(crate) enum PreparedRecoveryInfo {
    None,
    Recovered {
        draft_id: String,
        is_untitled: bool,
    },
    Conflict {
        path: PathBuf,
        draft_id: String,
        recovered_contents: String,
        disk_fingerprint: ContentFingerprint,
    },
}

pub(crate) struct PreparedRestoredTab {
    pub(crate) orig_idx: usize,
    pub(crate) content: Option<Box<OpenDocument>>,
    pub(crate) recovery: PreparedRecoveryInfo,
}

pub(crate) struct PreparedRestoredWindow {
    pub(crate) active_idx: usize,
    pub(crate) secondary_orig_idx: Option<usize>,
    pub(crate) doc_split_ratio: Option<f32>,
    pub(crate) tabs: Vec<PreparedRestoredTab>,
    pub(crate) sidebar_open: bool,
    pub(crate) pinned_folder_root: Option<PathBuf>,
}

struct MaterializedRestoredTab {
    new_tab: Option<Tab>,
    dedup_match: Option<(String, u64)>,
    recovered: Option<RecoveredTabRef>,
    conflict: Option<RecoveryConflict>,
}

pub(crate) struct StartupRestoreJob {
    pub(crate) config_path: PathBuf,
    pub(crate) restore_session_on_startup: bool,
    pub(crate) text_scale: f32,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum StartupRestoreResult {
    Skipped {
        prune_recovery: bool,
    },
    PrimaryActiveTab {
        orig_idx: usize,
        tab: PreparedRestoredTab,
    },
    Finished {
        primary_active_emitted: bool,
        primary_restored_active: usize,
        primary_secondary_orig_idx: Option<usize>,
        primary_doc_split_ratio: Option<f32>,
        primary_remaining: Vec<PreparedRestoredTab>,
        primary_sidebar_open: bool,
        primary_pinned_folder_root: Option<PathBuf>,
        secondary_windows: Vec<PreparedRestoredWindow>,
        keep_recovery_files: HashSet<String>,
    },
}

pub(crate) struct StartupRestoreState {
    pub(crate) config_path: PathBuf,
    pub(crate) primary_active_tab_id: Option<u64>,
    pub(crate) primary_active_orig_idx: Option<usize>,
    pub(crate) primary_recovered_tabs: Vec<(usize, RecoveredTabRef)>,
    pub(crate) primary_conflicts: Vec<(usize, RecoveryConflict)>,
}

impl StartupRestoreState {
    fn new(config_path: PathBuf) -> Self {
        Self {
            config_path,
            primary_active_tab_id: None,
            primary_active_orig_idx: None,
            primary_recovered_tabs: Vec::new(),
            primary_conflicts: Vec::new(),
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct StartupRestoreTestPauses {
    pause_before_start: bool,
    pause_after_active_tab: bool,
    released_on_drop: bool,
}

#[cfg(test)]
type StartupRestorePauseState = Arc<(Mutex<StartupRestoreTestPauses>, Condvar)>;

struct StartupRestoreWorkerJob {
    job: StartupRestoreJob,
    #[cfg(test)]
    pauses: StartupRestorePauseState,
}

struct StartupRestorePolicy;

impl WorkerPolicy for StartupRestorePolicy {
    type Queue = Option<StartupRestoreWorkerJob>;
    type Job = StartupRestoreWorkerJob;
    type EnqueueOutput = ();
    type Result = StartupRestoreResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-startup-restore";
    const CLEAR_PENDING_ON_DROP: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        *queue = Some(job);
    }

    fn execute_with_context(job: Self::Job, ctx: &WorkerContext<'_, Self>) {
        execute_startup_restore_job(job, ctx);
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, tx| s.apply_completed_startup_restore(tx));
        }
    }
}

#[derive(Default)]
pub(crate) struct StartupRestoreWorker {
    worker: SingleThreadWorker<StartupRestorePolicy>,
    #[cfg(test)]
    pauses: StartupRestorePauseState,
}

impl StartupRestoreWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn enqueue(&mut self, job: StartupRestoreJob) {
        self.worker.enqueue(StartupRestoreWorkerJob {
            job,
            #[cfg(test)]
            pauses: Arc::clone(&self.pauses),
        });
    }

    pub(crate) fn drain_completed(&self) -> Vec<StartupRestoreResult> {
        self.worker.drain_completed()
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        self.worker.has_pending_or_in_flight()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.worker.flush();
    }

    #[cfg(test)]
    pub(crate) fn has_worker(&self) -> bool {
        self.worker.has_worker()
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        self.worker.last_worker_thread_id()
    }

    #[cfg(test)]
    pub(crate) fn set_pause_before_start(&self, pause: bool) {
        let (lock, cvar) = &*self.pauses;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.pause_before_start = pause;
        cvar.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn set_pause_after_active_tab(&self, pause: bool) {
        let (lock, cvar) = &*self.pauses;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.pause_after_active_tab = pause;
        cvar.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn wait_for_completed_results(&self, min_count: usize) {
        self.worker.wait_for_completed_results(min_count);
    }
}

#[cfg(test)]
impl Drop for StartupRestoreWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.pauses;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.pause_before_start = false;
        state.pause_after_active_tab = false;
        state.released_on_drop = true;
        cvar.notify_all();
    }
}

#[cfg(test)]
fn wait_while_startup_restore_paused(
    pauses: &StartupRestorePauseState,
    is_paused: impl Fn(&StartupRestoreTestPauses) -> bool,
    ctx: &WorkerContext<'_, StartupRestorePolicy>,
) {
    let (lock, cvar) = &**pauses;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    while is_paused(&state) && !state.released_on_drop && !ctx.is_cancelled() {
        state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

struct RestoreTabContext<'a> {
    cfg_path: &'a Path,
    unclean: bool,
    restore_session_on_startup: bool,
    text_scale: f32,
}

fn prepare_restored_tab(
    ctx: &RestoreTabContext<'_>,
    window_tab_count: usize,
    orig_idx: usize,
    ptab: &PersistedTab,
    seen_paths: &mut HashSet<PathBuf>,
    keep_recovery_files: &mut HashSet<String>,
) -> Option<PreparedRestoredTab> {
    let target_mode = DocumentMode::from(ptab.mode);
    let maybe_draft = if ctx.unclean {
        ptab.recovery_id.as_deref().and_then(|id| {
            let dpath = session::recovery_draft_path(ctx.cfg_path, id);
            std::fs::read_to_string(&dpath)
                .ok()
                .map(|text| (id.to_owned(), dpath, text))
        })
    } else {
        None
    };

    match &ptab.kind {
        PersistedTabKind::Empty => {
            if ctx.restore_session_on_startup && window_tab_count == 1 {
                Some(PreparedRestoredTab {
                    orig_idx,
                    content: None,
                    recovery: PreparedRecoveryInfo::None,
                })
            } else {
                None
            }
        }
        PersistedTabKind::Untitled => {
            let (draft_id, dpath, draft_text) = maybe_draft?;
            if let Some(fname) = dpath.file_name().and_then(|n| n.to_str()) {
                keep_recovery_files.insert(fname.to_owned());
            }
            let mut doc = OpenDocument::new_with_text_scale(
                String::new(),
                DocumentOrigin::Untitled,
                ctx.text_scale,
            );
            doc.recovery_id = draft_id.clone();
            doc.set_mode_for_restore(target_mode);
            doc.apply_recovered_contents(draft_text, ContentFingerprint::of_str(""));
            Some(PreparedRestoredTab {
                orig_idx,
                content: Some(Box::new(doc)),
                recovery: PreparedRecoveryInfo::Recovered {
                    draft_id,
                    is_untitled: true,
                },
            })
        }
        PersistedTabKind::File { path } => {
            let canonical = crate::windows::canonicalize_path(path);
            let dedup_key = canonical.clone().unwrap_or_else(|| path.clone());
            if !seen_paths.insert(dedup_key) {
                return None;
            }
            if !ctx.restore_session_on_startup && maybe_draft.is_none() {
                return None;
            }
            match std::fs::read_to_string(path) {
                Ok(disk_contents) => {
                    let disk_fp = ContentFingerprint::of_str(&disk_contents);
                    let mut doc = OpenDocument::file_with_canonical_path(
                        disk_contents,
                        path.clone(),
                        canonical,
                        ctx.text_scale,
                    );
                    doc.set_mode_for_restore(target_mode);

                    let mut recovery = PreparedRecoveryInfo::None;
                    if let Some((draft_id, dpath, draft_text)) = maybe_draft {
                        if let Some(fname) = dpath.file_name().and_then(|n| n.to_str()) {
                            keep_recovery_files.insert(fname.to_owned());
                        }
                        doc.recovery_id = draft_id.clone();
                        let base_matches = ptab
                            .base_fingerprint
                            .map(ContentFingerprint::from)
                            .is_some_and(|base_fp| base_fp == disk_fp);
                        if base_matches {
                            doc.apply_recovered_contents(draft_text, disk_fp);
                            recovery = PreparedRecoveryInfo::Recovered {
                                draft_id,
                                is_untitled: false,
                            };
                        } else {
                            recovery = PreparedRecoveryInfo::Conflict {
                                path: path.clone(),
                                draft_id,
                                recovered_contents: draft_text,
                                disk_fingerprint: disk_fp,
                            };
                        }
                    }
                    Some(PreparedRestoredTab {
                        orig_idx,
                        content: Some(Box::new(doc)),
                        recovery,
                    })
                }
                Err(_) => {
                    let (draft_id, dpath, draft_text) = maybe_draft?;
                    if let Some(fname) = dpath.file_name().and_then(|n| n.to_str()) {
                        keep_recovery_files.insert(fname.to_owned());
                    }
                    let mut doc = OpenDocument::new_with_text_scale(
                        String::new(),
                        DocumentOrigin::Untitled,
                        ctx.text_scale,
                    );
                    doc.recovery_id = draft_id.clone();
                    doc.set_mode_for_restore(target_mode);
                    doc.apply_recovered_contents(draft_text, ContentFingerprint::of_str(""));
                    Some(PreparedRestoredTab {
                        orig_idx,
                        content: Some(Box::new(doc)),
                        recovery: PreparedRecoveryInfo::Recovered {
                            draft_id,
                            is_untitled: true,
                        },
                    })
                }
            }
        }
    }
}

fn execute_startup_restore_job(
    worker_job: StartupRestoreWorkerJob,
    worker_ctx: &WorkerContext<'_, StartupRestorePolicy>,
) {
    let StartupRestoreWorkerJob {
        job,
        #[cfg(test)]
        pauses,
    } = worker_job;
    let wake_handle = job.wake_handle.clone();
    let emit = |result: StartupRestoreResult| {
        worker_ctx.emit(result, wake_handle.clone());
    };

    #[cfg(test)]
    wait_while_startup_restore_paused(&pauses, |p| p.pause_before_start, worker_ctx);
    if worker_ctx.is_cancelled() {
        return;
    }

    let manifest_path = session::session_manifest_path(&job.config_path);
    let Some(manifest) = session::load_session_manifest(&manifest_path) else {
        emit(StartupRestoreResult::Skipped {
            prune_recovery: false,
        });
        return;
    };

    let unclean = !manifest.clean_shutdown;
    if !unclean && !job.restore_session_on_startup {
        emit(StartupRestoreResult::Skipped {
            prune_recovery: true,
        });
        return;
    }

    let ctx = RestoreTabContext {
        cfg_path: &job.config_path,
        unclean,
        restore_session_on_startup: job.restore_session_on_startup,
        text_scale: job.text_scale,
    };
    let mut keep_recovery_files: HashSet<String> = HashSet::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut primary_active_emitted = false;
    let mut primary_restored_active: usize = 0;
    let mut primary_secondary_orig_idx: Option<usize> = None;
    let mut primary_doc_split_ratio: Option<f32> = None;
    let mut primary_remaining: Vec<PreparedRestoredTab> = Vec::new();
    let mut primary_sidebar_open = false;
    let mut primary_pinned_folder_root: Option<PathBuf> = None;
    let mut secondary_windows: Vec<PreparedRestoredWindow> = Vec::new();

    if let Some(win0) = manifest.windows.first() {
        primary_sidebar_open = win0.sidebar_open;
        primary_pinned_folder_root = win0.pinned_folder_root.clone();
        primary_secondary_orig_idx = win0.secondary_tab_index;
        primary_doc_split_ratio = win0.doc_split_ratio;
        let handled_priority_idx = if !win0.tabs.is_empty() {
            let priority_idx = if win0.active < win0.tabs.len() {
                win0.active
            } else {
                0
            };
            if let Some(prepared) = prepare_restored_tab(
                &ctx,
                win0.tabs.len(),
                priority_idx,
                &win0.tabs[priority_idx],
                &mut seen_paths,
                &mut keep_recovery_files,
            ) {
                if prepared.content.is_some() {
                    primary_active_emitted = true;
                    emit(StartupRestoreResult::PrimaryActiveTab {
                        orig_idx: priority_idx,
                        tab: prepared,
                    });
                    #[cfg(test)]
                    wait_while_startup_restore_paused(
                        &pauses,
                        |p| p.pause_after_active_tab,
                        worker_ctx,
                    );
                } else {
                    if priority_idx == win0.active {
                        primary_restored_active = primary_remaining.len();
                    }
                    primary_remaining.push(prepared);
                }
            }
            Some(priority_idx)
        } else {
            None
        };

        for (orig_idx, ptab) in win0.tabs.iter().enumerate() {
            if worker_ctx.is_cancelled() {
                return;
            }
            if handled_priority_idx == Some(orig_idx) {
                continue;
            }
            if let Some(prepared) = prepare_restored_tab(
                &ctx,
                win0.tabs.len(),
                orig_idx,
                ptab,
                &mut seen_paths,
                &mut keep_recovery_files,
            ) {
                if !primary_active_emitted && orig_idx == win0.active {
                    primary_restored_active = primary_remaining.len();
                }
                primary_remaining.push(prepared);
            }
        }
    }

    for win in manifest.windows.iter().skip(1) {
        let mut tabs: Vec<PreparedRestoredTab> = Vec::new();
        let mut restored_active: usize = 0;
        for (orig_idx, ptab) in win.tabs.iter().enumerate() {
            if worker_ctx.is_cancelled() {
                return;
            }
            if let Some(prepared) = prepare_restored_tab(
                &ctx,
                win.tabs.len(),
                orig_idx,
                ptab,
                &mut seen_paths,
                &mut keep_recovery_files,
            ) {
                if orig_idx == win.active {
                    restored_active = tabs.len();
                }
                tabs.push(prepared);
            }
        }
        if !tabs.is_empty() {
            secondary_windows.push(PreparedRestoredWindow {
                active_idx: restored_active,
                secondary_orig_idx: win.secondary_tab_index,
                doc_split_ratio: win.doc_split_ratio,
                tabs,
                sidebar_open: win.sidebar_open,
                pinned_folder_root: win.pinned_folder_root.clone(),
            });
        }
    }

    if worker_ctx.is_cancelled() {
        return;
    }

    emit(StartupRestoreResult::Finished {
        primary_active_emitted,
        primary_restored_active,
        primary_secondary_orig_idx,
        primary_doc_split_ratio,
        primary_remaining,
        primary_sidebar_open,
        primary_pinned_folder_root,
        secondary_windows,
        keep_recovery_files,
    });
}

#[cfg(test)]
thread_local! {
    static DOCUMENT_SAVE_SYNC_ALL_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn document_save_sync_all_count_on_current_thread() -> usize {
    DOCUMENT_SAVE_SYNC_ALL_COUNT.with(std::cell::Cell::get)
}

pub(crate) struct DocumentSaveJob {
    pub(crate) job_id: u64,
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) path: PathBuf,
    pub(crate) snapshot: Arc<FingerprintSnapshot>,
    pub(crate) staged_dirs: Vec<Arc<tempfile::TempDir>>,
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) attachments: settings::AttachmentSettings,
    pub(crate) expected_disk_fingerprint: Option<ContentFingerprint>,
    pub(crate) expected_disk_metadata: Option<DiskMetadata>,
    pub(crate) force_overwrite: bool,
    pub(crate) is_auto_save: bool,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum DocumentSaveOutcome {
    Saved {
        fingerprint: ContentFingerprint,
        disk_metadata: Option<DiskMetadata>,
    },
    Conflict {
        disk_fingerprint: Option<ContentFingerprint>,
        disk_metadata: Option<DiskMetadata>,
        diff: Option<SaveConflictDiff>,
    },
    IoError(std::io::Error),
}

pub(crate) struct DocumentSaveResult {
    pub(crate) job_id: u64,
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) migrated_images: Vec<crate::format::MigratedImage>,
    pub(crate) is_auto_save: bool,
    pub(crate) outcome: DocumentSaveOutcome,
}

pub(crate) struct DocumentSaveQueue {
    pending: VecDeque<DocumentSaveJob>,
    next_job_id: u64,
}

impl Default for DocumentSaveQueue {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            next_job_id: 1,
        }
    }
}

impl WorkerQueue<DocumentSaveJob> for DocumentSaveQueue {
    fn pop_next(&mut self) -> Option<DocumentSaveJob> {
        self.pending.pop_front()
    }
    fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
    fn clear_pending(&mut self) {
        self.pending.clear();
    }
}

pub(crate) struct DocumentSavePolicy;

impl WorkerPolicy for DocumentSavePolicy {
    type Queue = DocumentSaveQueue;
    type Job = DocumentSaveJob;
    type EnqueueOutput = (u64, bool);
    type Result = DocumentSaveResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-doc-save";
    const CLEAR_PENDING_ON_DROP: bool = false;

    fn enqueue(queue: &mut Self::Queue, mut job: Self::Job) -> (u64, bool) {
        let job_id = queue.next_job_id;
        queue.next_job_id = queue.next_job_id.wrapping_add(1).max(1);
        job.job_id = job_id;

        // Coalesce duplicate pending jobs for the same (tab_id, path) while
        // preserving execution order for distinct paths. Never downgrade a
        // pending manual save into an auto-save.
        let mut coalesced = false;
        if let Some(pos) = queue
            .pending
            .iter()
            .position(|existing| existing.tab_id == job.tab_id && existing.path == job.path)
            && let Some(prev) = queue.pending.remove(pos)
        {
            coalesced = true;
            job.force_overwrite |= prev.force_overwrite;
            if job.wake_handle.is_none() {
                job.wake_handle = prev.wake_handle;
            }
            if !prev.is_auto_save && job.is_auto_save {
                job.is_auto_save = false;
                if prev.expected_disk_fingerprint.is_none() {
                    job.expected_disk_fingerprint = None;
                    job.expected_disk_metadata = None;
                }
            }
        }
        queue.pending.push_back(job);
        (job_id, coalesced)
    }
    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        Some(DOCUMENT_SAVE_SELF_CHAIN.with(|chain| {
            let mut chain = chain.borrow_mut();
            execute_document_save_job(job, Some(&mut chain))
        }))
    }
    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, tx| s.apply_completed_document_saves(tx));
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SelfSaveChainEntry {
    pub(crate) base: ContentFingerprint,
    pub(crate) latest: ContentFingerprint,
    pub(crate) latest_metadata: Option<DiskMetadata>,
}

pub(crate) type SelfSaveChain = HashMap<(u64, PathBuf), SelfSaveChainEntry>;

thread_local! {
    static DOCUMENT_SAVE_SELF_CHAIN: std::cell::RefCell<SelfSaveChain> =
        std::cell::RefCell::new(HashMap::new());
}

pub(crate) type DocumentSaveFlushHandle = WorkerFlushHandle<DocumentSavePolicy>;
pub(crate) type DocumentSaveWorker = SingleThreadWorker<DocumentSavePolicy>;

pub(crate) fn execute_document_save_job(
    job: DocumentSaveJob,
    self_chain: Option<&mut SelfSaveChain>,
) -> (DocumentSaveResult, Option<rune::AppHandle<State>>) {
    execute_document_save_job_at(job, self_chain, std::time::SystemTime::now())
}

pub(crate) fn execute_document_save_job_at(
    job: DocumentSaveJob,
    self_chain: Option<&mut SelfSaveChain>,
    now: std::time::SystemTime,
) -> (DocumentSaveResult, Option<rune::AppHandle<State>>) {
    let DocumentSaveJob {
        job_id,
        tab_id,
        edit_rev,
        path,
        snapshot,
        staged_dirs,
        workspace_root,
        attachments,
        expected_disk_fingerprint,
        expected_disk_metadata,
        force_overwrite,
        is_auto_save,
        wake_handle,
    } = job;

    let target_path = if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    {
        crate::windows::canonicalize_path(&path).unwrap_or_else(|| path.clone())
    } else {
        path.clone()
    };

    let chain_key = (tab_id, target_path.clone());
    if !force_overwrite && let Some(expected_fp) = expected_disk_fingerprint {
        let chained = self_chain
            .as_deref()
            .and_then(|chain| chain.get(&chain_key))
            .filter(|entry| expected_fp == entry.base || expected_fp == entry.latest)
            .copied();
        let (effective_expected, effective_expected_metadata) = match chained {
            Some(entry) => (entry.latest, entry.latest_metadata),
            None => (expected_fp, expected_disk_metadata),
        };
        match check_disk_fingerprint_or_metadata_at(&target_path, effective_expected_metadata, now)
        {
            Ok(DiskFingerprintCheck::UnchangedMetadata(_)) => {}
            Ok(DiskFingerprintCheck::Hashed {
                fingerprint: disk_fingerprint,
                metadata: disk_meta,
            }) if disk_fingerprint != effective_expected => {
                let diff = if is_auto_save {
                    None
                } else {
                    let disk_content = read_bounded_conflict_disk_content(&target_path);
                    let memory_text = snapshot.markdown_text();
                    Some(SaveConflictDiff::compute(Some(&disk_content), &memory_text))
                };
                return (
                    DocumentSaveResult {
                        job_id,
                        tab_id,
                        edit_rev,
                        path,
                        canonical_path: None,
                        migrated_images: Vec::new(),
                        is_auto_save,
                        outcome: DocumentSaveOutcome::Conflict {
                            disk_fingerprint: Some(disk_fingerprint),
                            disk_metadata: Some(disk_meta),
                            diff,
                        },
                    },
                    wake_handle,
                );
            }
            Ok(DiskFingerprintCheck::Hashed { .. }) => {}
            Ok(DiskFingerprintCheck::Missing) if is_auto_save => {
                return (
                    DocumentSaveResult {
                        job_id,
                        tab_id,
                        edit_rev,
                        path,
                        canonical_path: None,
                        migrated_images: Vec::new(),
                        is_auto_save,
                        outcome: DocumentSaveOutcome::Conflict {
                            disk_fingerprint: None,
                            disk_metadata: None,
                            diff: None,
                        },
                    },
                    wake_handle,
                );
            }
            Ok(DiskFingerprintCheck::Missing) => {}
            Err(err) => {
                return (
                    DocumentSaveResult {
                        job_id,
                        tab_id,
                        edit_rev,
                        path,
                        canonical_path: None,
                        migrated_images: Vec::new(),
                        is_auto_save,
                        outcome: DocumentSaveOutcome::IoError(err),
                    },
                    wake_handle,
                );
            }
        }
    }

    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut migrated_images = Vec::new();
    let write_res: std::io::Result<(ContentFingerprint, Option<DiskMetadata>)> = (|| {
        let mut tmp = tempfile::Builder::new()
            .prefix(".mdx-save-")
            .suffix(".tmp")
            .tempfile_in(parent)?;
        let fp = if staged_dirs.is_empty() {
            let (buf, fp) = snapshot.write_io(BufWriter::new(tmp.as_file_mut()))?;
            let _ = buf
                .into_inner()
                .map_err(std::io::IntoInnerError::into_error)?;
            fp
        } else {
            let (raw_bytes, _) = snapshot.write_io(Vec::new())?;
            let raw_md = String::from_utf8(raw_bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let (rewritten, migrated) = crate::format::migrate_staged_images_in_markdown(
                &raw_md,
                &staged_dirs,
                &target_path,
                workspace_root.as_deref(),
                &attachments,
            )?;
            migrated_images = migrated;
            {
                let mut writer = BufWriter::new(tmp.as_file_mut());
                std::io::Write::write_all(&mut writer, rewritten.as_bytes())?;
                let _ = writer
                    .into_inner()
                    .map_err(std::io::IntoInnerError::into_error)?;
            }
            ContentFingerprint::of_str(&rewritten)
        };
        #[cfg(test)]
        DOCUMENT_SAVE_SYNC_ALL_COUNT.with(|c| c.set(c.get() + 1));
        tmp.as_file().sync_all()?;
        #[cfg(unix)]
        if let Ok(meta) = std::fs::metadata(&target_path) {
            let _ = tmp.as_file().set_permissions(meta.permissions());
        }
        tmp.persist(&target_path).map_err(|e| e.error)?;
        let disk_metadata = DiskMetadata::read_path(&target_path);
        Ok((fp, disk_metadata))
    })();

    let (outcome, canonical_path) = match write_res {
        Ok((fingerprint, disk_metadata)) => {
            if let Some(chain) = self_chain {
                if let Some(expected_fp) = expected_disk_fingerprint {
                    let base = chain
                        .get(&chain_key)
                        .filter(|entry| expected_fp == entry.base || expected_fp == entry.latest)
                        .map_or(expected_fp, |entry| entry.base);
                    chain.insert(
                        chain_key,
                        SelfSaveChainEntry {
                            base,
                            latest: fingerprint,
                            latest_metadata: disk_metadata,
                        },
                    );
                } else {
                    chain.insert(
                        chain_key,
                        SelfSaveChainEntry {
                            base: fingerprint,
                            latest: fingerprint,
                            latest_metadata: disk_metadata,
                        },
                    );
                }
            }
            (
                DocumentSaveOutcome::Saved {
                    fingerprint,
                    disk_metadata,
                },
                crate::windows::canonicalize_path(&path),
            )
        }
        Err(err) => (DocumentSaveOutcome::IoError(err), None),
    };

    (
        DocumentSaveResult {
            job_id,
            tab_id,
            edit_rev,
            path,
            canonical_path,
            migrated_images,
            is_auto_save,
            outcome,
        },
        wake_handle,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageSaveTarget {
    RichBlock { block_id: u64 },
    FootnoteDef { block_id: u64 },
    TableCell { block_id: u64, cell: (usize, usize) },
    Source,
}
pub(crate) struct PendingImageSave {
    pub(crate) tab_id: u64,
    pub(crate) target: ImageSaveTarget,
    pub(crate) insert_offset: usize,
    pub(crate) doc_path: Option<PathBuf>,
    pub(crate) image: rune::clipboard::ClipboardImage,
}

pub(crate) enum ImageSavePayload {
    ClipboardPng {
        target: ImageSaveTarget,
        insert_offset: usize,
        image: rune::clipboard::ClipboardImage,
    },
    DroppedImages {
        images: Vec<PathBuf>,
    },
}

pub(crate) struct ImageSaveJob {
    pub(crate) tab_id: u64,
    pub(crate) doc_path: Option<PathBuf>,
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) attachments: settings::AttachmentSettings,
    pub(crate) staged_dir: Option<Arc<tempfile::TempDir>>,
    pub(crate) payload: ImageSavePayload,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct CopiedDroppedImage {
    pub(crate) resolved_path: PathBuf,
    pub(crate) newly_copied: bool,
}

pub(crate) enum ImageSaveResultPayload {
    ClipboardPng {
        target: ImageSaveTarget,
        insert_offset: usize,
        outcome: std::io::Result<PathBuf>,
    },
    DroppedImages {
        copied: Vec<CopiedDroppedImage>,
    },
}

pub(crate) struct ImageSaveResult {
    pub(crate) tab_id: u64,
    pub(crate) doc_path: Option<PathBuf>,
    pub(crate) staged_dir: Option<Arc<tempfile::TempDir>>,
    pub(crate) payload: ImageSaveResultPayload,
}

pub(crate) struct ImageSavePolicy;

impl WorkerPolicy for ImageSavePolicy {
    type Queue = VecDeque<ImageSaveJob>;
    type Job = ImageSaveJob;
    type EnqueueOutput = ();
    type Result = ImageSaveResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-image-save";
    const CLEAR_PENDING_ON_DROP: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        queue.push_back(job);
    }
    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        let wake_handle = job.wake_handle;
        let (staged_dir, payload) = match job.payload {
            ImageSavePayload::ClipboardPng {
                target,
                insert_offset,
                image,
            } => {
                let (staged_dir, outcome) = execute_image_save_target(
                    image.png(),
                    job.doc_path.as_deref(),
                    job.workspace_root.as_deref(),
                    &job.attachments,
                    job.staged_dir,
                );
                (
                    staged_dir,
                    ImageSaveResultPayload::ClipboardPng {
                        target,
                        insert_offset,
                        outcome,
                    },
                )
            }
            ImageSavePayload::DroppedImages { images } => {
                let (staged_dir, copied) = execute_dropped_image_copies(
                    &images,
                    job.doc_path.as_deref(),
                    job.workspace_root.as_deref(),
                    &job.attachments,
                    job.staged_dir,
                );
                (staged_dir, ImageSaveResultPayload::DroppedImages { copied })
            }
        };
        Some((
            ImageSaveResult {
                tab_id: job.tab_id,
                doc_path: job.doc_path,
                staged_dir,
                payload,
            },
            wake_handle,
        ))
    }
    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _tx| s.apply_completed_image_saves());
        }
    }
}

pub(crate) type ImageSaveWorker = SingleThreadWorker<ImageSavePolicy>;

fn execute_image_save_target(
    png: &[u8],
    doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    attachments: &settings::AttachmentSettings,
    existing_staged_dir: Option<Arc<tempfile::TempDir>>,
) -> (Option<Arc<tempfile::TempDir>>, std::io::Result<PathBuf>) {
    if let Some(doc_path) = doc_path {
        (
            None,
            crate::format::save_pasted_png(png, doc_path, workspace_root, attachments),
        )
    } else {
        let dir = match existing_staged_dir {
            Some(d) => d,
            None => match tempfile::Builder::new().prefix("mdx-staged-").tempdir() {
                Ok(d) => Arc::new(d),
                Err(e) => return (None, Err(e)),
            },
        };
        let res = crate::format::save_pasted_png_in_dir(png, dir.path());
        (Some(dir), res)
    }
}

fn execute_dropped_image_copies(
    images: &[PathBuf],
    doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    attachments: &settings::AttachmentSettings,
    existing_staged_dir: Option<Arc<tempfile::TempDir>>,
) -> (Option<Arc<tempfile::TempDir>>, Vec<CopiedDroppedImage>) {
    if let Some(doc_path) = doc_path {
        let target_dir =
            crate::format::resolve_attachment_dir(doc_path, workspace_root, attachments);
        let copied = images
            .iter()
            .map(
                |src| match crate::format::copy_image_into_dir(src, &target_dir) {
                    Ok(dst) => {
                        let newly_copied = dst != *src;
                        CopiedDroppedImage {
                            resolved_path: dst,
                            newly_copied,
                        }
                    }
                    Err(_) => CopiedDroppedImage {
                        resolved_path: src.clone(),
                        newly_copied: false,
                    },
                },
            )
            .collect();
        (None, copied)
    } else {
        let staged_dir = existing_staged_dir.or_else(|| {
            tempfile::Builder::new()
                .prefix("mdx-staged-")
                .tempdir()
                .ok()
                .map(Arc::new)
        });
        if let Some(dir) = staged_dir {
            let copied = images
                .iter()
                .map(
                    |src| match crate::format::copy_image_into_dir(src, dir.path()) {
                        Ok(dst) => {
                            let newly_copied = dst != *src;
                            CopiedDroppedImage {
                                resolved_path: dst,
                                newly_copied,
                            }
                        }
                        Err(_) => CopiedDroppedImage {
                            resolved_path: src.clone(),
                            newly_copied: false,
                        },
                    },
                )
                .collect();
            (Some(dir), copied)
        } else {
            let copied = images
                .iter()
                .map(|src| CopiedDroppedImage {
                    resolved_path: src.clone(),
                    newly_copied: false,
                })
                .collect();
            (None, copied)
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            tabs: vec![Tab::empty(1)],
            active: 0,
            secondary_tab_id: None,
            focused_pane: ActivePane::Primary,
            doc_split_ratio: settings::SPLIT_RATIO_DEFAULT,
            next_tab_id: 2,
            tab_drag: TabDragState::default(),
            tab_context_menu: None,
            spellcheck_menu: None,
            spellcheck_status: None,
            spellcheck_status_clear_at: None,
            files_menu: None,
            sidebar_open: false,
            sidebar_mode: SidebarMode::default(),
            folder_tree: FolderTreeState::default(),
            file_tree_context_menu: None,
            file_tree_inline_edit: None,
            file_delete_confirm: None,
            workspace_search: WorkspaceSearchState::default(),
            pending_navigation: None,
            outline_width: OUTLINE_PANEL_WIDTH,
            outline_drag: None,
            split_ratio: settings::SPLIT_RATIO_DEFAULT,
            split_drag: None,
            outline_minimap_open: false,
            outline_minimap_hovered: false,
            outline_minimap_dismissed_while_hovered: false,
            overlay_focus_stack: Vec::new(),
            recent: Vec::new(),
            recent_folders: Vec::new(),
            config_path: None,
            internal_watcher_paths_config: None,
            internal_watcher_paths: Vec::new(),
            last_persisted_config: None,
            pending_persisted_config: None,
            config_writer: settings::ConfigWriter::new(),
            config_alert: None,
            config_alert_details_expanded: false,
            copy_status: crate::ui::CopyStatusTracker::default(),
            window_size: None,
            window_maximized: false,
            window_config_save_at: None,
            last_seen_version: None,
            pending_changelog: None,
            unsaved_confirm: None,
            save_conflict: None,
            pending_after_save: None,
            appearance: AppearanceSettings::default(),
            focus_mode: false,
            typewriter_mode: false,
            auto_save_enabled: false,
            auto_save_interval_secs: settings::AUTO_SAVE_INTERVAL_DEFAULT_SECS,
            restore_session_on_startup: true,
            auto_pair_enabled: true,
            spellcheck_enabled: true,
            spellcheck_language: crate::spellcheck::DEFAULT_SPELLCHECK_LANGUAGE.to_owned(),
            custom_dictionary_words: Vec::new(),
            spellcheck_settings_epoch: 1,
            next_spellcheck_suggest_id: 1,
            auto_update_links_on_rename: true,
            attachments: settings::AttachmentSettings::default(),
            last_system_text_scale: AtomicU32::new(1.0_f32.to_bits()),
            last_system_dark: AtomicBool::new(false),
            last_body_width: AtomicU32::new(DEFAULT_WINDOW_WIDTH.to_bits()),
            shortcuts: ShortcutConfig::default(),
            settings: None,
            command_palette: None,
            default_editor_backend: Arc::new(default_editor::NoopDefaultEditorBackend),
            default_editor_worker: default_editor::DefaultEditorWorker::new(),
            default_editor_last_status: None,
            updater: updater::UpdaterState::default(),
            drag_over: false,
            errors: ErrorQueue::default(),
            export_notice: None,
            link_rewrite_notice: None,
            link_rewrite_undo: None,
            next_link_rewrite_batch_id: 1,
            loaded_window: PRIMARY_WINDOW_KEY.to_owned(),
            other_windows: BTreeMap::new(),
            window_meta: initial_window_meta(),
            pending_remove_windows: Vec::new(),
            next_window_id: 2,
            next_focus_seq: 2,
            tab_tear: None,
            primary_handle: None,
            dirty_worker: DirtyReconcileWorker::new(),
            split_preview_worker: SplitPreviewWorker::new(),
            doc_io_worker: DocumentIoWorker::new(),
            doc_save_worker: DocumentSaveWorker::new(),
            export_worker: ExportWorker::new(),
            image_save_worker: ImageSaveWorker::new(),
            image_loader: crate::image_loader::ImageLoader::new(),
            mermaid_worker: crate::mermaid::MermaidWorker::new(),
            spellcheck_worker: crate::spellcheck::SpellcheckWorker::default(),
            session_worker: SessionRecoveryWorker::new(),
            startup_restore_worker: StartupRestoreWorker::new(),
            startup_restore: None,
            session_manifest_dirty: false,
            session_manifest_save_at: None,
            last_persisted_session: None,
            last_closed_session: None,
            recovery_prompt: None,
            folder_scan_worker: FolderScanWorker::new(),
            file_tree_op_worker: FileTreeOpWorker::new(),
            workspace_search_worker: WorkspaceSearchWorker::new(),
            link_index_worker: crate::wikilink::LinkIndexWorker::new(),
            link_rewrite_worker: crate::link_rewrite::LinkRewriteWorker::new(),
            file_watcher: FileWatcher::new(),
            next_open_batch_id: 1,
            pending_open_batches: BTreeMap::new(),
            io_activity: IoActivityState::default(),
            #[cfg(test)]
            force_async_doc_io: false,
        }
    }
}

impl State {
    pub(crate) fn set_system_text_scale(&self, scale: f32) {
        let sanitized = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        self.last_system_text_scale
            .store(sanitized.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn system_text_scale(&self) -> f32 {
        f32::from_bits(self.last_system_text_scale.load(Ordering::Relaxed))
    }

    pub(crate) fn set_system_dark(&self, dark: bool) {
        self.last_system_dark.store(dark, Ordering::Relaxed);
    }

    pub(crate) fn active_theme_preset(&self) -> settings::ThemePreset {
        self.appearance
            .active_preset(self.last_system_dark.load(Ordering::Relaxed))
    }

    pub(crate) fn effective_text_scale(&self) -> f32 {
        settings::effective_text_scale(self.system_text_scale(), self.appearance.text_scale)
    }

    pub(crate) fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    pub(crate) fn window_title_for_tab(tab: &Tab, lang: Language) -> String {
        if tab.is_empty() {
            "mdx".to_owned()
        } else {
            format!("{} - mdx", tab.title(lang))
        }
    }

    pub(crate) fn window_title(&self) -> String {
        Self::window_title_for_tab(self.active_tab(), self.appearance.language)
    }

    pub(crate) fn primary_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub(crate) fn secondary_tab_index(&self) -> Option<usize> {
        let sec_id = self.secondary_tab_id?;
        let idx = self.tabs.iter().position(|t| t.id == sec_id)?;
        (idx != self.active).then_some(idx)
    }

    pub(crate) fn secondary_tab(&self) -> Option<&Tab> {
        self.secondary_tab_index().map(|idx| &self.tabs[idx])
    }

    pub(crate) fn has_secondary_pane(&self) -> bool {
        self.secondary_tab_index().is_some()
    }

    pub(crate) fn focused_tab_index(&self) -> usize {
        if self.focused_pane == ActivePane::Secondary
            && let Some(sec_idx) = self.secondary_tab_index()
        {
            return sec_idx;
        }
        self.active
    }

    pub(crate) fn active_tab(&self) -> &Tab {
        &self.tabs[self.focused_tab_index()]
    }

    pub(crate) fn active_document(&self) -> Option<&OpenDocument> {
        self.active_tab().as_document()
    }

    pub(crate) fn active_document_mut(&mut self) -> Option<&mut OpenDocument> {
        let idx = self.focused_tab_index();
        self.tabs[idx].as_document_mut()
    }

    pub(crate) fn document_by_tab_id(&self, tab_id: u64) -> Option<&OpenDocument> {
        self.tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(Tab::as_document)
    }

    pub(crate) fn document_by_tab_id_mut(&mut self, tab_id: u64) -> Option<&mut OpenDocument> {
        self.tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .and_then(Tab::as_document_mut)
    }

    pub(crate) fn sync_pane_scopes(&mut self) {
        let primary_id = self.tabs.get(self.active).map(|t| t.id);
        let secondary_id = self.secondary_tab_index().map(|idx| self.tabs[idx].id);
        for tab in &mut self.tabs {
            let tab_id = tab.id;
            if let Some(doc) = tab.as_document_mut() {
                doc.ui_pane_scope = if secondary_id.is_some() {
                    if Some(tab_id) == primary_id {
                        Some((ActivePane::Primary, tab_id))
                    } else if Some(tab_id) == secondary_id {
                        Some((ActivePane::Secondary, tab_id))
                    } else {
                        None
                    }
                } else {
                    None
                };
            }
        }
    }

    pub(crate) fn sanitize_dual_pane_state(&mut self) {
        if let Some(sec_id) = self.secondary_tab_id {
            let valid = self
                .tabs
                .iter()
                .position(|t| t.id == sec_id)
                .is_some_and(|idx| idx != self.active);
            if !valid {
                self.secondary_tab_id = None;
                self.focused_pane = ActivePane::Primary;
            }
        } else {
            self.focused_pane = ActivePane::Primary;
        }
        self.doc_split_ratio = settings::sanitize_split_ratio(self.doc_split_ratio);
        self.sync_pane_scopes();
    }

    pub(crate) fn focus_pane(&mut self, pane: ActivePane) {
        let target = if pane == ActivePane::Secondary && self.has_secondary_pane() {
            ActivePane::Secondary
        } else {
            ActivePane::Primary
        };
        if self.focused_pane == target {
            return;
        }
        self.commit_active_document_block();
        self.focused_pane = target;
        if self.sidebar_open
            && self.sidebar_mode == SidebarMode::Outline
            && let Some(doc) = self.active_document_mut()
            && doc.mode.uses_source_buffer()
        {
            doc.refresh_source_headings_if_dirty();
        }
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
    }

    pub(crate) fn focus_other_pane(&mut self) -> bool {
        if !self.has_secondary_pane() {
            return false;
        }
        self.focus_pane(self.focused_pane.other());
        true
    }

    pub(crate) fn open_tab_to_side(&mut self, tab_id: u64) -> bool {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.split_drag = None;
        self.reset_outline_minimap_state();
        let Some(target_idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        if self.tabs.len() <= 1 {
            return false;
        }
        self.commit_active_document_block();
        if target_idx == self.active {
            // If opening the primary tab to the side, keep primary in place and
            // pick the next tab as the secondary pane.
            let other_idx = (self.active + 1) % self.tabs.len();
            self.secondary_tab_id = Some(self.tabs[other_idx].id);
        } else {
            self.secondary_tab_id = Some(tab_id);
        }
        self.focused_pane = ActivePane::Secondary;
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
        self.mark_session_manifest_dirty();
        true
    }

    pub(crate) fn open_to_side(&mut self) -> bool {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.split_drag = None;
        self.reset_outline_minimap_state();
        self.commit_active_document_block();
        if self.tabs.len() <= 1 {
            let id = self.alloc_tab_id();
            self.tabs.push(Tab::empty(id));
            self.secondary_tab_id = Some(id);
            self.focused_pane = ActivePane::Secondary;
            self.sanitize_dual_pane_state();
            self.sync_active_document_text_scale();
            self.mark_session_manifest_dirty();
            return true;
        }
        if let Some(sec_idx) = self.secondary_tab_index() {
            // Cycle secondary to another tab if available, otherwise focus secondary.
            let next_idx = (sec_idx + 1) % self.tabs.len();
            if next_idx != self.active {
                self.secondary_tab_id = Some(self.tabs[next_idx].id);
            }
            self.focused_pane = ActivePane::Secondary;
            self.sanitize_dual_pane_state();
            self.sync_active_document_text_scale();
            self.sync_auto_folder_root();
            self.mark_session_manifest_dirty();
            return true;
        }
        let other_idx = (self.active + 1) % self.tabs.len();
        let other_id = self.tabs[other_idx].id;
        self.open_tab_to_side(other_id)
    }

    pub(crate) fn swap_split_panes(&mut self) -> bool {
        let Some(sec_idx) = self.secondary_tab_index() else {
            return false;
        };
        self.tab_context_menu = None;
        self.split_drag = None;
        self.commit_active_document_block();
        let old_primary_id = self.tabs[self.active].id;
        self.active = sec_idx;
        self.secondary_tab_id = Some(old_primary_id);
        self.focused_pane = self.focused_pane.other();
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
        self.mark_session_manifest_dirty();
        true
    }

    pub(crate) fn close_secondary_pane(&mut self) -> bool {
        if !self.has_secondary_pane() {
            return false;
        }
        self.tab_context_menu = None;
        self.split_drag = None;
        self.commit_active_document_block();
        self.secondary_tab_id = None;
        self.focused_pane = ActivePane::Primary;
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
        self.mark_session_manifest_dirty();
        true
    }

    pub(crate) fn close_primary_pane(&mut self) -> bool {
        let Some(sec_idx) = self.secondary_tab_index() else {
            return false;
        };
        self.tab_context_menu = None;
        self.split_drag = None;
        self.commit_active_document_block();
        self.active = sec_idx;
        self.secondary_tab_id = None;
        self.focused_pane = ActivePane::Primary;
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
        self.mark_session_manifest_dirty();
        true
    }

    pub(crate) fn has_unsaved_documents(&self) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.as_document().is_some_and(OpenDocument::is_dirty))
    }

    pub(crate) fn has_unsaved_documents_any_window(&self) -> bool {
        (self.is_window_open(&self.loaded_window) && self.has_unsaved_documents())
            || self.other_windows.iter().any(|(key, slot)| {
                self.is_window_open(key)
                    && slot
                        .tabs
                        .iter()
                        .any(|tab| tab.as_document().is_some_and(OpenDocument::is_dirty))
            })
    }

    fn snapshot_config(&self) -> settings::PersistedConfig {
        settings::PersistedConfig {
            theme: self.appearance.theme,
            light_preset: self.appearance.light_preset.sanitize_light(),
            dark_preset: self.appearance.dark_preset.sanitize_dark(),
            language: self.appearance.language,
            base_font: self.appearance.base_font.clone(),
            code_font: self.appearance.code_font.clone(),
            text_scale: self.appearance.text_scale,
            export_css_path: self.appearance.export_css_path.clone(),
            prose_width: self.appearance.prose_width,
            line_height: settings::sanitize_line_height(self.appearance.line_height),
            focus_mode: self.focus_mode,
            typewriter_mode: self.typewriter_mode,
            shortcuts: self.shortcuts.clone(),
            outline_width: self.outline_width,
            split_ratio: settings::sanitize_split_ratio(self.split_ratio),
            sidebar_mode: self.sidebar_mode,
            window_width: self.window_size.map(|(w, _)| w),
            window_height: self.window_size.map(|(_, h)| h),
            window_maximized: self.window_maximized,
            last_seen_version: self.last_seen_version.clone(),
            pending_changelog: self.pending_changelog.clone(),
            recent: self.recent.clone(),
            recent_folders: self.recent_folders.clone(),
            auto_save_enabled: self.auto_save_enabled,
            auto_save_interval_secs: settings::sanitize_auto_save_interval_secs(
                self.auto_save_interval_secs,
            ),
            restore_session_on_startup: self.restore_session_on_startup,
            auto_pair_enabled: self.auto_pair_enabled,
            spellcheck_enabled: self.spellcheck_enabled,
            spellcheck_language: self.spellcheck_language.clone(),
            custom_dictionary_words: self.custom_dictionary_words.clone(),
            auto_update_links_on_rename: self.auto_update_links_on_rename,
            attachment_folder_mode: self.attachments.folder_mode,
            attachment_subfolder: settings::sanitize_attachment_subfolder(
                &self.attachments.subfolder,
            ),
            attachment_custom_folder: self.attachments.custom_folder.clone(),
            copy_dropped_images: self.attachments.copy_dropped_images,
        }
    }

    pub(crate) fn set_auto_save_enabled(&mut self, enabled: bool) {
        if self.auto_save_enabled == enabled {
            return;
        }
        self.auto_save_enabled = enabled;
        self.reset_auto_save_timers();
        self.persist_config();
    }

    pub(crate) fn set_auto_save_interval_secs(&mut self, secs: u64) {
        let sanitized = settings::sanitize_auto_save_interval_secs(secs);
        if self.auto_save_interval_secs == sanitized {
            return;
        }
        self.auto_save_interval_secs = sanitized;
        self.reset_auto_save_timers();
        self.persist_config();
    }

    pub(crate) fn set_restore_session_on_startup(&mut self, enabled: bool) {
        if self.restore_session_on_startup == enabled {
            return;
        }
        self.restore_session_on_startup = enabled;
        self.persist_config();
    }

    pub(crate) fn set_auto_pair_enabled(&mut self, enabled: bool) {
        if self.auto_pair_enabled == enabled {
            return;
        }
        self.auto_pair_enabled = enabled;
        self.persist_config();
    }

    fn invalidate_all_documents_spellcheck(&mut self, clear_results: bool, immediate: bool) {
        let reset_doc = |doc: &mut OpenDocument| {
            if clear_results {
                doc.spellcheck.clear_results();
            } else {
                doc.spellcheck.invalidate();
            }
            if immediate {
                doc.spellcheck.debounce_at = Some(0.0);
            }
        };
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                reset_doc(doc);
            }
        }
        for slot in self.other_windows.values_mut() {
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    reset_doc(doc);
                }
            }
        }
    }

    pub(crate) fn set_spellcheck_enabled(&mut self, enabled: bool) {
        if self.spellcheck_enabled == enabled {
            return;
        }
        self.spellcheck_enabled = enabled;
        self.spellcheck_settings_epoch = self.spellcheck_settings_epoch.wrapping_add(1);
        if !enabled {
            self.spellcheck_menu = None;
            self.clear_overlay_focus(OverlayKind::SpellcheckContextMenu);
        }
        self.invalidate_all_documents_spellcheck(!enabled, enabled);
        self.persist_config();
    }

    pub(crate) fn set_spellcheck_language(&mut self, language: &str) {
        let sanitized = crate::spellcheck::sanitize_spellcheck_language(language);
        if self.spellcheck_language == sanitized {
            return;
        }
        self.spellcheck_language = sanitized;
        self.spellcheck_settings_epoch = self.spellcheck_settings_epoch.wrapping_add(1);
        self.spellcheck_menu = None;
        self.clear_overlay_focus(OverlayKind::SpellcheckContextMenu);
        self.invalidate_all_documents_spellcheck(false, true);
        self.persist_config();
    }

    pub(crate) fn add_custom_dictionary_word(&mut self, raw_word: &str) -> bool {
        let Some(clean) = crate::spellcheck::normalize_custom_word(raw_word) else {
            return false;
        };
        let mut next = self.custom_dictionary_words.clone();
        next.push(clean.clone());
        let normalized = crate::spellcheck::normalize_custom_words(next);
        if normalized == self.custom_dictionary_words {
            return false;
        }
        self.custom_dictionary_words = normalized;
        self.spellcheck_status =
            Some(crate::spellcheck::SpellcheckStatusEvent::AddedToDictionary { word: clean });
        self.spellcheck_status_clear_at = None;
        self.spellcheck_settings_epoch = self.spellcheck_settings_epoch.wrapping_add(1);
        self.invalidate_all_documents_spellcheck(false, true);
        self.persist_config();
        true
    }

    pub(crate) fn remove_custom_dictionary_word(&mut self, word: &str) -> bool {
        let needle = word.trim().to_lowercase();
        let removed_word = self
            .custom_dictionary_words
            .iter()
            .find(|w| w.to_lowercase() == needle)
            .cloned();
        let before = self.custom_dictionary_words.len();
        self.custom_dictionary_words
            .retain(|w| w.to_lowercase() != needle);
        if self.custom_dictionary_words.len() == before {
            return false;
        }
        self.spellcheck_status = Some(
            crate::spellcheck::SpellcheckStatusEvent::RemovedFromDictionary {
                word: removed_word.unwrap_or_else(|| word.trim().to_owned()),
            },
        );
        self.spellcheck_status_clear_at = None;
        self.spellcheck_settings_epoch = self.spellcheck_settings_epoch.wrapping_add(1);
        self.invalidate_all_documents_spellcheck(false, true);
        self.persist_config();
        true
    }

    pub(crate) fn submit_settings_custom_dictionary_word(&mut self) -> bool {
        let raw = self
            .settings
            .as_ref()
            .map(|d| d.custom_dict_input.text.clone())
            .unwrap_or_default();
        let added = self.add_custom_dictionary_word(&raw);
        if let Some(d) = &mut self.settings {
            d.custom_dict_input.text.clear();
            d.custom_dict_input.set_caret(0);
            d.custom_dict_input.sync_invariants();
        }
        added
    }

    pub(crate) fn ignore_word_in_active_document(&mut self, word: &str) -> bool {
        let Some(clean) = crate::spellcheck::normalize_custom_word(word) else {
            return false;
        };
        let lower = clean.to_lowercase();
        let Some(doc) = self.active_document_mut() else {
            return false;
        };
        if !doc.spellcheck.ignored_words.insert(lower) {
            return false;
        }
        doc.spellcheck.ignored_rev = doc.spellcheck.ignored_rev.wrapping_add(1);
        doc.spellcheck.invalidate();
        doc.spellcheck.debounce_at = Some(0.0);
        self.spellcheck_status =
            Some(crate::spellcheck::SpellcheckStatusEvent::IgnoredInDocument { word: clean });
        self.spellcheck_status_clear_at = None;
        true
    }

    pub(crate) fn set_auto_update_links_on_rename(&mut self, enabled: bool) {
        if self.auto_update_links_on_rename == enabled {
            return;
        }
        self.auto_update_links_on_rename = enabled;
        self.persist_config();
    }
    pub(crate) fn set_attachment_folder_mode(&mut self, mode: settings::AttachmentFolderMode) {
        if self.attachments.folder_mode == mode {
            return;
        }
        self.attachments.folder_mode = mode;
        if mode == settings::AttachmentFolderMode::Subfolder
            && let Some(dialog) = &mut self.settings
        {
            dialog.attachment_subfolder_edit = rune::TextEdit::new(&self.attachments.subfolder);
        }
        self.persist_config();
    }

    pub(crate) fn set_attachment_subfolder(&mut self, raw: &str) {
        let sanitized = settings::sanitize_attachment_subfolder(raw);
        if self.attachments.subfolder == sanitized {
            return;
        }
        self.attachments.subfolder = sanitized;
        self.persist_config();
    }

    pub(crate) fn set_attachment_custom_folder(&mut self, path: Option<PathBuf>) {
        let normalized = path.filter(|p| !p.as_os_str().is_empty());
        if self.attachments.custom_folder == normalized {
            return;
        }
        self.attachments.custom_folder = normalized;
        self.persist_config();
    }

    pub(crate) fn set_copy_dropped_images(&mut self, enabled: bool) {
        if self.attachments.copy_dropped_images == enabled {
            return;
        }
        self.attachments.copy_dropped_images = enabled;
        self.persist_config();
    }

    fn reset_auto_save_timers(&mut self) {
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                doc.auto_save_at = None;
            }
        }
        for slot in self.other_windows.values_mut() {
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    doc.auto_save_at = None;
                }
            }
        }
    }

    pub(crate) fn sync_active_document_text_scale(&mut self) {
        let scale = self.effective_text_scale();
        let prose_width = self.appearance.prose_width;
        let line_height = settings::sanitize_line_height(self.appearance.line_height);
        if let Some(doc) = self.active_document_mut() {
            doc.sync_layout_metrics(scale, prose_width, line_height);
        }
    }

    pub(crate) fn invalidate_document_layouts_for_scale(&mut self, scale: f32) {
        let prose_width = self.appearance.prose_width;
        let line_height = settings::sanitize_line_height(self.appearance.line_height);
        if let Some(doc) = self.active_document_mut() {
            doc.sync_layout_metrics(scale, prose_width, line_height);
        }
    }

    pub(crate) fn set_focus_mode(&mut self, enabled: bool) -> bool {
        if self.focus_mode == enabled {
            return false;
        }
        self.focus_mode = enabled;
        self.persist_config();
        true
    }

    pub(crate) fn toggle_focus_mode(&mut self) -> bool {
        self.set_focus_mode(!self.focus_mode)
    }

    pub(crate) fn set_typewriter_mode(&mut self, enabled: bool, tx: &mut Tx) -> bool {
        if self.typewriter_mode == enabled {
            return false;
        }
        self.typewriter_mode = enabled;
        if let Some(doc) = self.active_document_mut() {
            doc.typewriter_last_target = None;
            doc.typewriter_last_source_line = None;
        }
        if enabled {
            self.sync_typewriter_scroll(tx);
        }
        self.persist_config();
        true
    }

    pub(crate) fn toggle_typewriter_mode(&mut self, tx: &mut Tx) -> bool {
        self.set_typewriter_mode(!self.typewriter_mode, tx)
    }

    pub(crate) fn sync_typewriter_scroll(&mut self, tx: &mut Tx) {
        if !self.typewriter_mode {
            if let Some(doc) = self.active_document_mut() {
                doc.typewriter_last_target = None;
                doc.typewriter_last_source_line = None;
            }
            return;
        }
        let Some(doc) = self.active_document_mut() else {
            return;
        };
        match doc.mode {
            DocumentMode::Preview => {
                doc.typewriter_last_source_line = None;
                let current = doc.active_block_id().map(|id| {
                    let rev = doc.block_revs.get(&id).copied().unwrap_or(0);
                    (id, doc.structure_rev, rev)
                });
                if current == doc.typewriter_last_target {
                    return;
                }
                doc.typewriter_last_target = current;
                if let Some((block_id, _, _)) = current
                    && let Some(idx) = doc.blocks.position_by_id(block_id)
                    && let Some(row_key) = doc.cached_row_keys.get(idx).cloned()
                {
                    let scroll_key = doc.document_scroll_key();
                    let scoped_row = doc.scoped_row_key(&row_key);
                    tx.scroll_center_in(scroll_key, scoped_row);
                }
            }
            DocumentMode::Source | DocumentMode::Split => {
                doc.typewriter_last_target = None;
                let line = doc.source_caret_line();
                if doc.typewriter_last_source_line == Some(line) {
                    return;
                }
                doc.typewriter_last_source_line = Some(line);
                let target_y = doc.source_typewriter_scroll_y();
                let source_scroll_key = doc.source_scroll_key();
                tx.scroll_to_y(source_scroll_key, target_y);
            }
        }
    }

    pub(crate) fn force_typewriter_recenter(&mut self, tx: &mut Tx) {
        if !self.typewriter_mode {
            return;
        }
        if let Some(doc) = self.active_document_mut() {
            doc.typewriter_last_target = None;
            doc.typewriter_last_source_line = None;
        }
        self.sync_typewriter_scroll(tx);
    }

    pub(crate) fn set_prose_width(&mut self, width: settings::ProseWidth) -> bool {
        if self.appearance.prose_width == width {
            return false;
        }
        self.appearance.prose_width = width;
        self.sync_active_document_text_scale();
        self.persist_config();
        true
    }

    pub(crate) fn set_line_height(&mut self, next: f32) -> bool {
        let clamped = settings::sanitize_line_height(next);
        if (self.appearance.line_height - clamped).abs() < 1e-4 {
            return false;
        }
        self.appearance.line_height = clamped;
        self.sync_active_document_text_scale();
        self.persist_config();
        true
    }

    pub(crate) fn step_line_height_up(&mut self) -> bool {
        let next = settings::step_line_height_up(self.appearance.line_height);
        self.set_line_height(next)
    }

    pub(crate) fn step_line_height_down(&mut self) -> bool {
        let next = settings::step_line_height_down(self.appearance.line_height);
        self.set_line_height(next)
    }

    pub(crate) fn reset_line_height(&mut self) -> bool {
        self.set_line_height(settings::LINE_HEIGHT_DEFAULT)
    }

    pub(crate) fn set_text_scale(&mut self, next: f32) -> bool {
        let clamped = settings::sanitize_text_scale(next);
        if (self.appearance.text_scale - clamped).abs() < 1e-4 {
            return false;
        }
        self.appearance.text_scale = clamped;
        self.invalidate_document_layouts_for_scale(self.effective_text_scale());
        self.persist_config();
        true
    }

    pub(crate) fn zoom_in(&mut self) -> bool {
        let next = settings::step_text_scale_up(self.appearance.text_scale);
        self.set_text_scale(next)
    }

    pub(crate) fn zoom_out(&mut self) -> bool {
        let next = settings::step_text_scale_down(self.appearance.text_scale);
        self.set_text_scale(next)
    }

    pub(crate) fn zoom_reset(&mut self) -> bool {
        self.set_text_scale(settings::TEXT_SCALE_DEFAULT)
    }

    pub(crate) fn persist_config(&mut self) {
        self.apply_completed_config_writes();
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let cfg = self.snapshot_config();
        if self.pending_persisted_config.as_ref() == Some(&cfg) {
            return;
        }
        if self.pending_persisted_config.is_none()
            && self.last_persisted_config.as_ref() == Some(&cfg)
        {
            return;
        }
        self.pending_persisted_config = Some(cfg.clone());
        self.config_writer
            .enqueue(path, cfg, self.primary_handle.clone());
    }

    pub(crate) fn retry_persist_config(&mut self, tx: Option<&mut Tx>) {
        self.apply_completed_config_writes();
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let cfg = self.snapshot_config();
        if self.config_writer.has_pending_or_in_flight()
            && self.pending_persisted_config.as_ref() == Some(&cfg)
        {
            return;
        }
        self.pending_persisted_config = Some(cfg.clone());
        self.config_writer
            .enqueue(path, cfg, self.primary_handle.clone());
        if self.primary_handle.is_none()
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_millis(16));
        }
    }

    pub(crate) fn apply_completed_config_writes(&mut self) -> bool {
        let results = self.config_writer.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        let still_busy = self.config_writer.has_pending_or_in_flight();
        for res in results {
            match res.outcome {
                Ok(()) => {
                    self.last_persisted_config = Some(res.cfg.clone());
                    if !still_busy && self.pending_persisted_config.as_ref() == Some(&res.cfg) {
                        self.pending_persisted_config = None;
                    }
                    if matches!(self.config_alert, Some(ConfigAlert::SaveFailed { .. })) {
                        self.clear_config_alert();
                        changed = true;
                    }
                }
                Err(error) => {
                    if self.last_persisted_config.as_ref() == Some(&res.cfg) {
                        self.last_persisted_config = None;
                    }
                    if !still_busy && self.pending_persisted_config.as_ref() == Some(&res.cfg) {
                        self.pending_persisted_config = None;
                    }
                    let next_alert = Some(ConfigAlert::SaveFailed { error });
                    if self.set_config_alert(next_alert) {
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub(crate) fn config_flush_handle(&self) -> settings::ConfigFlushHandle {
        self.config_writer.flush_handle()
    }

    pub(crate) fn flush_config_sync(&mut self) {
        self.persist_config();
        self.config_writer.flush();
        self.apply_completed_config_writes();
    }

    pub(crate) fn doc_save_flush_handle(&self) -> DocumentSaveFlushHandle {
        self.doc_save_worker.flush_handle()
    }

    pub(crate) fn flush_document_saves_sync(&self) {
        self.doc_save_worker.flush();
    }

    #[cfg(test)]
    pub(crate) fn config_write_count(&self) -> usize {
        self.config_writer.writes_completed()
    }

    pub(crate) fn clear_config_alert(&mut self) {
        self.config_alert = None;
        self.config_alert_details_expanded = false;
    }

    pub(crate) fn set_config_alert(&mut self, alert: Option<ConfigAlert>) -> bool {
        if self.config_alert != alert {
            self.config_alert = alert;
            self.config_alert_details_expanded = false;
            true
        } else {
            false
        }
    }

    pub(crate) fn set_config_path(&mut self, path: Option<PathBuf>) {
        self.config_path = path.clone();
        self.internal_watcher_paths_config = path.clone();
        self.internal_watcher_paths.clear();
        let Some(cfg_path) = path.as_deref() else {
            return;
        };
        for p in [
            cfg_path.to_path_buf(),
            session::session_manifest_path(cfg_path),
            session::recovery_dir_path(cfg_path),
        ] {
            if let Some(canon) = canonicalize_or_parent(&p)
                && canon != p
            {
                self.internal_watcher_paths.push(canon);
            }
            self.internal_watcher_paths.push(p);
        }
    }

    pub(crate) fn apply_loaded_config(
        &mut self,
        path: PathBuf,
        outcome: settings::ConfigLoadOutcome,
        tx: Option<&mut Tx>,
    ) {
        self.set_config_path(Some(path.clone()));
        self.window_config_save_at = None;
        self.pending_persisted_config = None;
        let cfg = match outcome {
            settings::ConfigLoadOutcome::Loaded(cfg) => {
                self.clear_config_alert();
                *cfg
            }
            settings::ConfigLoadOutcome::Missing => {
                self.last_persisted_config = None;
                self.clear_config_alert();
                return;
            }
            settings::ConfigLoadOutcome::Corrupt(error) => {
                let backup_path = settings::backup_config_file(&path).ok();
                self.last_persisted_config = None;
                self.set_config_alert(Some(ConfigAlert::StartupLoadFailed {
                    issue: ConfigLoadIssue::Corrupt,
                    error,
                    backup_path,
                }));
                return;
            }
            settings::ConfigLoadOutcome::Unreadable(error) => {
                let backup_path = settings::backup_config_file(&path).ok();
                self.last_persisted_config = None;
                self.set_config_alert(Some(ConfigAlert::StartupLoadFailed {
                    issue: ConfigLoadIssue::Unreadable,
                    error,
                    backup_path,
                }));
                return;
            }
        };
        self.appearance.theme = cfg.theme;
        self.appearance.light_preset = cfg.light_preset.sanitize_light();
        self.appearance.dark_preset = cfg.dark_preset.sanitize_dark();
        self.appearance.language = cfg.language;
        self.appearance.base_font = cfg.base_font;
        self.appearance.code_font = cfg.code_font;
        self.appearance.text_scale = settings::sanitize_text_scale(cfg.text_scale);
        self.appearance.export_css_path = cfg.export_css_path;
        self.appearance.prose_width = cfg.prose_width;
        self.appearance.line_height = settings::sanitize_line_height(cfg.line_height);
        self.focus_mode = cfg.focus_mode;
        self.typewriter_mode = cfg.typewriter_mode;
        self.shortcuts = cfg.shortcuts;
        self.invalidate_document_layouts_for_scale(self.effective_text_scale());
        if cfg.outline_width.is_finite() {
            self.outline_width = cfg
                .outline_width
                .clamp(OUTLINE_MIN_WIDTH, OUTLINE_MAX_WIDTH);
        }
        self.split_ratio = settings::sanitize_split_ratio(cfg.split_ratio);
        self.sidebar_mode = cfg.sidebar_mode;
        self.window_size = sanitize_window_size(cfg.window_width, cfg.window_height);
        self.window_maximized = cfg.window_maximized;
        self.last_seen_version = cfg.last_seen_version;
        self.pending_changelog = cfg.pending_changelog;
        self.recent = cfg.recent;
        self.recent.truncate(MAX_RECENT_FILES);
        self.recent_folders = cfg.recent_folders;
        self.recent_folders.truncate(MAX_RECENT_FOLDERS);
        self.auto_save_enabled = cfg.auto_save_enabled;
        self.auto_save_interval_secs =
            settings::sanitize_auto_save_interval_secs(cfg.auto_save_interval_secs);
        self.restore_session_on_startup = cfg.restore_session_on_startup;
        self.auto_pair_enabled = cfg.auto_pair_enabled;
        self.spellcheck_enabled = cfg.spellcheck_enabled;
        self.spellcheck_language =
            crate::spellcheck::sanitize_spellcheck_language(&cfg.spellcheck_language);
        self.custom_dictionary_words =
            crate::spellcheck::normalize_custom_words(cfg.custom_dictionary_words);
        self.spellcheck_settings_epoch = self.spellcheck_settings_epoch.wrapping_add(1);
        self.invalidate_all_documents_spellcheck(!self.spellcheck_enabled, self.spellcheck_enabled);
        self.auto_update_links_on_rename = cfg.auto_update_links_on_rename;
        self.attachments = settings::AttachmentSettings {
            folder_mode: cfg.attachment_folder_mode,
            subfolder: settings::sanitize_attachment_subfolder(&cfg.attachment_subfolder),
            custom_folder: cfg
                .attachment_custom_folder
                .filter(|p| !p.as_os_str().is_empty()),
            copy_dropped_images: cfg.copy_dropped_images,
        };
        self.last_persisted_config = Some(self.snapshot_config());
        if let Some(tx) = tx {
            settings::apply_fonts(&self.appearance, tx);
        }
    }

    pub(crate) fn consume_startup_changelog(
        &mut self,
        current_version: &str,
    ) -> updater::StartupChangelogAction {
        let had_pending = self.pending_changelog.is_some();
        let pending = self.pending_changelog.take();
        let action = updater::resolve_startup_changelog(
            current_version,
            self.last_seen_version.as_deref(),
            pending,
        );
        if self.last_seen_version.as_deref() != Some(current_version) || had_pending {
            self.last_seen_version = Some(current_version.to_owned());
            self.pending_changelog = None;
            self.persist_config();
        }
        action
    }

    #[cfg(test)]
    pub(crate) fn load_config(&mut self, path: PathBuf, tx: Option<&mut Tx>) {
        let cfg = settings::load_config_from(&path);
        self.apply_loaded_config(path, cfg, tx);
    }

    pub(crate) fn schedule_window_config_save(&mut self, tx: &mut Tx) {
        if self.config_path.is_none() {
            return;
        }
        let due = tx.clock() + WINDOW_CONFIG_SAVE_DEBOUNCE_SECS;
        self.window_config_save_at = Some(due);
        tx.wake_at(due);
    }

    pub(crate) fn poll_window_config_save(&mut self, now: f64) {
        if self.window_config_save_at.is_some_and(|due| now >= due) {
            self.window_config_save_at = None;
            self.persist_config();
        }
    }

    pub(crate) fn update_window_bounds(
        &mut self,
        restored_size: Option<(f32, f32)>,
        maximized: bool,
        tx: &mut Tx,
    ) {
        let mut should_save = false;
        if self.window_maximized != maximized {
            self.window_maximized = maximized;
            should_save = true;
        }
        if let Some(size) = restored_size
            && self.window_size != Some(size)
        {
            let first_default_sync = self.window_size.is_none() && size == DEFAULT_WINDOW_SIZE;
            self.window_size = Some(size);
            self.last_body_width
                .store(size.0.to_bits(), Ordering::Relaxed);
            if !first_default_sync {
                should_save = true;
            }
        }
        if should_save {
            self.schedule_window_config_save(tx);
        }
    }

    pub(crate) fn record_window_placement(&mut self, placement: WindowPlacement, tx: &mut Tx) {
        self.record_window_meta_placement(placement);
        if placement.minimized || placement.full_screen {
            return;
        }
        let restored_size = if placement.maximized {
            placement
                .restore
                .and_then(|(_, size)| logical_window_size(size, placement.scale))
        } else {
            logical_window_size(placement.content_size, placement.scale)
        };
        self.update_window_bounds(restored_size, placement.maximized, tx);
    }

    #[cfg(any(test, all(unix, not(target_os = "macos"))))]
    pub(crate) fn record_window_geometry_sample(
        &mut self,
        physical_size: (u32, u32),
        scale: f64,
        maximized: bool,
        full_screen: bool,
        tx: &mut Tx,
    ) {
        if full_screen || physical_size.0 == 0 || physical_size.1 == 0 {
            return;
        }
        let restored_size = if maximized {
            None
        } else {
            logical_window_size(physical_size, scale)
        };
        self.update_window_bounds(restored_size, maximized, tx);
    }

    pub(crate) fn commit_active_document_block(&mut self) {
        if let Some(doc) = self.active_document_mut() {
            doc.clear_editor_focus();
        }
    }

    fn default_editor_wake(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.primary_handle.clone().map(|handle| {
            Box::new(move || {
                handle.update(|s, tx| {
                    s.poll_default_editor(tx);
                });
            }) as Box<dyn FnOnce() + Send>
        })
    }

    pub(crate) fn reset_outline_minimap_state(&mut self) {
        self.outline_minimap_open = false;
        self.outline_minimap_hovered = false;
        self.outline_minimap_dismissed_while_hovered = false;
        self.clear_overlay_focus(OverlayKind::OutlineMinimap);
    }

    pub(crate) fn push_overlay_focus(
        &mut self,
        kind: OverlayKind,
        trigger_key: impl Into<String>,
        keyboard: bool,
    ) {
        self.overlay_focus_stack.retain(|entry| entry.kind != kind);
        self.overlay_focus_stack.push(OverlayFocusEntry {
            kind,
            trigger_key: trigger_key.into(),
            keyboard,
        });
    }

    pub(crate) fn capture_overlay_focus(&mut self, kind: OverlayKind, tx: &Tx) {
        let keyboard_triggered = tx.by_keys() || tx.focus_visible();
        let prior = tx
            .focused()
            .filter(|k| !k.is_empty())
            .map(|k| {
                (
                    k.to_owned(),
                    keyboard_triggered && !Self::is_text_input_focus_key(k),
                )
            })
            .or_else(|| self.current_find_replace_editor_focus())
            .or_else(|| self.fallback_focus_target());
        if let Some((key, keyboard)) = prior {
            self.push_overlay_focus(kind, key, keyboard);
        }
    }

    pub(crate) fn remove_overlay_focus(&mut self, kind: OverlayKind) -> Option<OverlayFocusEntry> {
        let idx = self
            .overlay_focus_stack
            .iter()
            .rposition(|entry| entry.kind == kind)?;
        Some(self.overlay_focus_stack.remove(idx))
    }

    pub(crate) fn clear_overlay_focus(&mut self, kind: OverlayKind) {
        self.overlay_focus_stack.retain(|entry| entry.kind != kind);
    }

    pub(crate) fn has_overlay_focus(&self, kind: OverlayKind) -> bool {
        self.overlay_focus_stack
            .iter()
            .any(|entry| entry.kind == kind)
    }

    fn is_text_input_focus_key(key: &str) -> bool {
        key == "source-editor"
            || key == "files-inline-edit"
            || key == "attachment-subfolder-input"
            || key.starts_with("rich-block-")
            || key.starts_with("footnote-block-")
            || key.ends_with("/input")
            || (key.starts_with("table-") && key.contains("-cell-"))
    }

    pub(crate) fn is_split_layout_active(&self) -> bool {
        if !self
            .active_document()
            .is_some_and(|doc| doc.mode == DocumentMode::Split)
        {
            return false;
        }
        let body_w = f32::from_bits(self.last_body_width.load(Ordering::Relaxed));
        let outline_w = crate::ui::outline::clamp_outline_width(self.outline_width, body_w);
        let slot_w = if self.sidebar_open {
            outline_w + crate::ui::outline::OUTLINE_DIVIDER_WIDTH
        } else {
            0.0
        };
        let pane_w = (body_w - slot_w).max(crate::ui::outline::OUTLINE_MIN_CONTENT_WIDTH);
        pane_w >= crate::ui::SPLIT_MIN_TOTAL_WIDTH
    }

    pub(crate) fn is_focus_key_valid(&self, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        if key == "settings-button" || key == "command-palette-button" {
            return true;
        }
        if key == "files-new-folder" || key == "files-new-file" {
            return self.sidebar_open
                && self.sidebar_mode == SidebarMode::Files
                && self.folder_tree.root.is_some();
        }
        if key == "files-empty-new-file" {
            return self.sidebar_open
                && self.sidebar_mode == SidebarMode::Files
                && self.folder_tree.root.is_some()
                && self.folder_tree.flat_rows.is_empty();
        }
        if key == "files-inline-edit" {
            return self.sidebar_open
                && self.sidebar_mode == SidebarMode::Files
                && self.file_tree_inline_edit.is_some();
        }
        if key.starts_with("tree-dir-") || key.starts_with("tree-file-") {
            return self.sidebar_open
                && self.sidebar_mode == SidebarMode::Files
                && self.folder_tree.flat_rows.iter().any(|r| r.key == key);
        }
        if key == "action-find" {
            return self.active_document().is_some();
        }
        if key == "update-indicator" {
            return !matches!(self.updater.phase, updater::UpdatePhase::Idle);
        }
        if matches!(
            key,
            "notice-review-changes"
                | "notice-reload"
                | "notice-save-as"
                | "notice-retry-reload"
                | "notice-dismiss"
        ) {
            return self.active_document().is_some_and(|doc| {
                matches!(
                    (key, doc.notice.as_ref()),
                    (
                        "notice-review-changes" | "notice-reload",
                        Some(DocumentNotice::ExternalChange { .. }),
                    ) | (
                        "notice-save-as",
                        Some(
                            DocumentNotice::ExternalChange { .. }
                                | DocumentNotice::DetachedDuplicate { .. },
                        ),
                    ) | ("notice-retry-reload", Some(DocumentNotice::ReloadSkipped))
                        | ("notice-dismiss", Some(_))
                )
            });
        }
        if key == "link-rewrite-notice-undo" {
            return self.link_rewrite_notice.as_ref().is_some_and(|n| {
                matches!(
                    n.kind,
                    crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: true }
                )
            });
        }
        if key == "link-rewrite-notice-close" {
            return self.link_rewrite_notice.is_some();
        }
        if key == "open-button" {
            return self.active_document().is_none();
        }
        if key == "recent-files-clear" {
            return self.active_document().is_none() && !self.recent.is_empty();
        }
        if key == "recent-folders-clear" {
            return self.active_document().is_none() && !self.recent_folders.is_empty();
        }
        if let Some(rest) = key.strip_prefix("recent-folder-remove-") {
            return self.active_document().is_none()
                && rest
                    .parse::<usize>()
                    .ok()
                    .is_some_and(|idx| idx < self.recent_folders.len());
        }
        if let Some(rest) = key.strip_prefix("recent-folder-") {
            return self.active_document().is_none()
                && rest
                    .parse::<usize>()
                    .ok()
                    .is_some_and(|idx| idx < self.recent_folders.len());
        }
        if let Some(rest) = key.strip_prefix("recent-remove-") {
            return self.active_document().is_none()
                && rest
                    .parse::<usize>()
                    .ok()
                    .is_some_and(|idx| idx < self.recent.len());
        }
        if let Some(rest) = key.strip_prefix("recent-") {
            return self.active_document().is_none()
                && rest
                    .parse::<usize>()
                    .ok()
                    .is_some_and(|idx| idx < self.recent.len());
        }
        if let Some(rest) = key.strip_prefix("t-") {
            return rest
                .parse::<u64>()
                .ok()
                .is_some_and(|tab_id| self.tabs.iter().any(|t| t.id == tab_id));
        }
        if key == "source-editor" {
            return self
                .active_document()
                .is_some_and(|doc| matches!(doc.mode, DocumentMode::Source | DocumentMode::Split));
        }
        if key == "split-resize-handle"
            || matches!(key, "split-ratio-30" | "split-ratio-50" | "split-ratio-70")
        {
            return self.is_split_layout_active();
        }
        if key == "outline-minimap" {
            return !self.sidebar_open
                && self.active_document().is_some_and(|doc| {
                    doc.mode == DocumentMode::Preview && !doc.cached_headings.is_empty()
                });
        }
        if key == "format-block-type" {
            return self
                .active_document()
                .is_some_and(OpenDocument::has_rich_format_selection);
        }
        let preview_rendered = |doc: &OpenDocument| {
            doc.mode == DocumentMode::Preview
                || (doc.mode == DocumentMode::Split && self.is_split_layout_active())
        };
        if let Some(rest) = key.strip_prefix("block-drag-") {
            return rest.parse::<u64>().ok().is_some_and(|block_id| {
                self.active_document().is_some_and(|doc| {
                    preview_rendered(doc) && doc.blocks.position_by_id(block_id).is_some()
                })
            });
        }
        if let Some(rest) = key.strip_prefix("code-lang-") {
            return rest.parse::<u64>().ok().is_some_and(|block_id| {
                self.active_document().is_some_and(|doc| {
                    preview_rendered(doc)
                        && doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| {
                                matches!(b, crate::rich_md::EditorBlock::Code { .. })
                            })
                            .unwrap_or(false)
                })
            });
        }
        if let Some(rest) = key
            .strip_prefix("code-editor-")
            .and_then(|s| s.strip_suffix("/input"))
        {
            return rest.parse::<u64>().ok().is_some_and(|block_id| {
                self.active_document().is_some_and(|doc| {
                    preview_rendered(doc)
                        && doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| {
                                matches!(b, crate::rich_md::EditorBlock::Code { .. })
                            })
                            .unwrap_or(false)
                })
            });
        }
        if let Some(rest) = key.strip_prefix("rich-block-") {
            return rest.parse::<u64>().ok().is_some_and(|block_id| {
                self.active_document().is_some_and(|doc| {
                    preview_rendered(doc)
                        && doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| {
                                matches!(b, crate::rich_md::EditorBlock::Rich { .. })
                            })
                            .unwrap_or(false)
                })
            });
        }
        if let Some(rest) = key.strip_prefix("footnote-block-") {
            return rest.parse::<u64>().ok().is_some_and(|block_id| {
                self.active_document().is_some_and(|doc| {
                    preview_rendered(doc) && doc.blocks.is_footnote_def_id(block_id)
                })
            });
        }
        if let Some(rest) = key.strip_prefix("table-")
            && let Some((id_part, cell_part)) = rest.split_once("-cell-")
            && let Some((r_part, c_part)) = cell_part.split_once('-')
            && let (Ok(block_id), Ok(r), Ok(c)) = (
                id_part.parse::<u64>(),
                r_part.parse::<usize>(),
                c_part.parse::<usize>(),
            )
        {
            return self.active_document().is_some_and(|doc| {
                preview_rendered(doc)
                    && doc
                        .blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| match b {
                            crate::rich_md::EditorBlock::Table { table, .. } => {
                                table.cell(r, c).is_some()
                            }
                            _ => false,
                        })
                        .unwrap_or(false)
            });
        }
        true
    }

    pub(crate) fn fallback_focus_target(&self) -> Option<(String, bool)> {
        if let Some(doc) = self.active_document() {
            match doc.mode {
                DocumentMode::Source | DocumentMode::Split => {
                    return Some(("source-editor".to_owned(), false));
                }
                DocumentMode::Preview => {
                    if let Some(code_id) = doc.active_code_block
                        && doc.blocks.position_by_id(code_id).is_some()
                    {
                        return Some((format!("code-editor-{code_id}/input"), false));
                    }
                    if let Some(fid) = doc.focused_block
                        && let Some(target) = doc
                            .blocks
                            .with_block_by_id(fid, doc.focused_block, |b| match b {
                                crate::rich_md::EditorBlock::Rich { .. } => {
                                    Some(format!("rich-block-{fid}"))
                                }
                                crate::rich_md::EditorBlock::FootnoteDef { .. } => {
                                    Some(format!("footnote-block-{fid}"))
                                }
                                crate::rich_md::EditorBlock::Table { table, .. } => {
                                    let (r, c) = table.active_cell;
                                    table.cell(r, c).map(|_| crate::table::cell_key(fid, r, c))
                                }
                                _ => None,
                            })
                            .flatten()
                    {
                        return Some((target, false));
                    }
                }
            }
        }
        self.tabs
            .get(self.active)
            .or_else(|| self.tabs.first())
            .map(|tab| (format!("t-{}", tab.key_id()), true))
    }

    pub(crate) fn focus_validated_target(&mut self, key: String, keyboard: bool, tx: &mut Tx) {
        let resolved = if self.is_focus_key_valid(&key) {
            Some((key, keyboard))
        } else {
            self.fallback_focus_target()
        };
        let Some((target, kb)) = resolved else {
            return;
        };
        if let Some(rest) = target
            .strip_prefix("code-editor-")
            .and_then(|s| s.strip_suffix("/input"))
            && let Ok(block_id) = rest.parse::<u64>()
            && let Some(doc) = self.active_document_mut()
            && let Some(crate::rich_md::EditorBlock::Code { edit, .. }) =
                doc.blocks.materialize_by_id_mut(block_id)
        {
            edit.focused = true;
            doc.active_code_block = Some(block_id);
            doc.focused_block = Some(block_id);
            doc.bump_block_rev(block_id);
        } else if let Some(rest) = target.strip_prefix("rich-block-")
            && let Ok(block_id) = rest.parse::<u64>()
            && let Some(doc) = self.active_document_mut()
            && let Some(crate::rich_md::EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(block_id)
        {
            edit.focused = true;
            doc.focused_block = Some(block_id);
        } else if let Some(rest) = target.strip_prefix("footnote-block-")
            && let Ok(block_id) = rest.parse::<u64>()
            && let Some(doc) = self.active_document_mut()
            && let Some(crate::rich_md::EditorBlock::FootnoteDef { edit, .. }) =
                doc.blocks.materialize_by_id_mut(block_id)
        {
            edit.focused = true;
            doc.focused_block = Some(block_id);
            doc.bump_block_rev(block_id);
        }
        tx.focus(target, kb);
    }

    pub(crate) fn restore_overlay_focus(
        &mut self,
        kind: OverlayKind,
        fallback_key: Option<&str>,
        tx: &mut Tx,
    ) {
        let entry = self.remove_overlay_focus(kind);
        let candidate = match entry {
            Some(entry) => Some((entry.trigger_key, entry.keyboard)),
            None => fallback_key
                .map(|k| (k.to_owned(), !Self::is_text_input_focus_key(k)))
                .or_else(|| self.fallback_focus_target()),
        };
        if let Some((key, keyboard)) = candidate {
            self.focus_validated_target(key, keyboard, tx);
        }
    }

    pub(crate) fn restore_focus_after_banner_dismiss(&mut self, tx: &mut Tx) {
        let keyboard = tx.by_keys() || tx.focus_visible();
        if let Some((target, default_kb)) = self.fallback_focus_target() {
            self.focus_validated_target(target, keyboard && default_kb, tx);
        }
    }

    pub(crate) fn dismiss_document_notice(
        &mut self,
        tab_id: u64,
        dismissed_fingerprint: Option<ContentFingerprint>,
        tx: &mut Tx,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
            && let Some(doc) = tab.as_document_mut()
        {
            if let Some(fp) = dismissed_fingerprint {
                doc.dismissed_external_fingerprint = Some(fp);
            }
            doc.notice = None;
        }
        self.restore_focus_after_banner_dismiss(tx);
    }

    pub(crate) fn dismiss_link_rewrite_notice(&mut self, tx: &mut Tx) {
        self.link_rewrite_notice = None;
        self.restore_focus_after_banner_dismiss(tx);
    }

    pub(crate) fn restore_focus_after_recent_change(
        &mut self,
        removed_from_files: bool,
        removed_idx: Option<usize>,
        tx: &mut Tx,
    ) {
        let keyboard = tx.by_keys() || tx.focus_visible();
        let target = if removed_from_files {
            if let Some(idx) = removed_idx
                && !self.recent.is_empty()
            {
                let next_idx = idx.min(self.recent.len() - 1);
                format!("recent-{next_idx}")
            } else if !self.recent_folders.is_empty() {
                "recent-folder-0".to_owned()
            } else {
                "open-button".to_owned()
            }
        } else if let Some(idx) = removed_idx
            && !self.recent_folders.is_empty()
        {
            let next_idx = idx.min(self.recent_folders.len() - 1);
            format!("recent-folder-{next_idx}")
        } else if !self.recent.is_empty() {
            "recent-0".to_owned()
        } else {
            "open-button".to_owned()
        };
        self.focus_validated_target(target, keyboard, tx);
    }

    fn current_find_replace_editor_focus(&self) -> Option<(String, bool)> {
        let doc = self.active_document()?;
        match doc.mode {
            DocumentMode::Source | DocumentMode::Split => Some(("source-editor".to_owned(), false)),
            DocumentMode::Preview => {
                if let Some(code_id) = doc.active_code_block
                    && doc.blocks.position_by_id(code_id).is_some()
                {
                    return Some((format!("code-editor-{code_id}/input"), false));
                }
                let fid = doc.focused_block?;
                doc.blocks
                    .with_block_by_id(fid, doc.focused_block, |b| match b {
                        crate::rich_md::EditorBlock::Rich { .. } => {
                            Some((format!("rich-block-{fid}"), false))
                        }
                        crate::rich_md::EditorBlock::FootnoteDef { .. } => {
                            Some((format!("footnote-block-{fid}"), false))
                        }
                        crate::rich_md::EditorBlock::Code { .. } => {
                            Some((format!("code-editor-{fid}/input"), false))
                        }
                        crate::rich_md::EditorBlock::Table { table, .. } => {
                            let (r, c) = table.active_cell;
                            table
                                .cell(r, c)
                                .map(|_| (crate::table::cell_key(fid, r, c), false))
                        }
                        _ => None,
                    })
                    .flatten()
            }
        }
    }

    pub(crate) fn open_find_replace(
        &mut self,
        replace: bool,
        fallback_trigger: Option<(&str, bool)>,
        tx: &mut Tx,
    ) {
        let Some((was_open, bar_focused)) = self
            .active_document()
            .map(|doc| (doc.find_replace.open, doc.find_replace.has_input_focus()))
        else {
            return;
        };
        let editor_focus = if !bar_focused {
            self.current_find_replace_editor_focus()
        } else {
            None
        };
        if !was_open {
            let prior = editor_focus
                .or_else(|| fallback_trigger.map(|(k, kb)| (k.to_owned(), kb)))
                .or_else(|| self.fallback_focus_target());
            if let Some((key, keyboard)) = prior {
                self.push_overlay_focus(OverlayKind::FindReplace, key, keyboard);
            }
        } else if let Some((key, keyboard)) = editor_focus {
            self.push_overlay_focus(OverlayKind::FindReplace, key, keyboard);
        }
        if let Some(doc) = self.active_document_mut() {
            doc.open_find_replace(replace, tx);
        }
    }

    pub(crate) fn close_find_replace(&mut self, tx: &mut Tx) {
        let Some(mode) = self.active_document_mut().map(|doc| {
            doc.close_find_replace(tx);
            doc.mode
        }) else {
            self.clear_overlay_focus(OverlayKind::FindReplace);
            return;
        };
        if mode == DocumentMode::Source {
            self.clear_overlay_focus(OverlayKind::FindReplace);
        } else {
            self.restore_overlay_focus(OverlayKind::FindReplace, None, tx);
        }
    }

    pub(crate) fn open_tab_context_menu_for_anchor(
        &mut self,
        tab_id: u64,
        anchor_key: String,
        trigger_key: String,
        keyboard: bool,
        tx: &mut Tx,
    ) {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return;
        }
        let (fallback_x, fallback_y) = self
            .window_meta
            .get(&self.loaded_window)
            .and_then(|m| m.tab_bar_rect)
            .map(|[bx, by, _, bh]| (bx + 12.0, by + bh))
            .unwrap_or((12.0, TITLEBAR_HEIGHT));
        self.push_overlay_focus(OverlayKind::TabContextMenu, trigger_key, keyboard);
        self.tab_context_menu = Some(TabContextMenuState {
            tab_id,
            x: fallback_x,
            y: fallback_y,
        });
        tx.read_layout(anchor_key, move |s: &mut State, rect, _| {
            if let Some([x, y, _, h]) = rect
                && let Some(menu) = &mut s.tab_context_menu
                && menu.tab_id == tab_id
            {
                menu.x = x;
                menu.y = y + h;
            }
        });
    }

    pub(crate) fn dismiss_tab_context_menu(&mut self, tx: &mut Tx) -> bool {
        let Some(menu) = self.tab_context_menu.take() else {
            return false;
        };
        let fallback = format!("t-{}", menu.tab_id);
        self.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_spellcheck_menu(
        &mut self,
        tab_id: u64,
        target: crate::spellcheck::SpellcheckTarget,
        word: String,
        x: f32,
        y: f32,
        trigger_key: String,
        keyboard: bool,
        tx: &mut Tx,
    ) {
        if !self.spellcheck_enabled || word.is_empty() {
            return;
        }
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.file_tree_context_menu = None;
        self.clear_overlay_focus(OverlayKind::FileTreeContextMenu);
        let request_id = self.next_spellcheck_suggest_id;
        self.next_spellcheck_suggest_id = self.next_spellcheck_suggest_id.wrapping_add(1);
        self.push_overlay_focus(OverlayKind::SpellcheckContextMenu, trigger_key, keyboard);
        self.spellcheck_menu = Some(crate::spellcheck::SpellcheckContextMenuState {
            tab_id,
            target,
            word: word.clone(),
            suggestions: Vec::new(),
            loading_suggestions: true,
            suggest_request_id: request_id,
            x,
            y,
        });
        self.spellcheck_worker
            .enqueue_suggest(crate::spellcheck::SuggestWordJob {
                request_id,
                word,
                language: self.spellcheck_language.clone(),
                dicts_dir: crate::spellcheck::dictionaries_dir_from_config(
                    self.config_path.as_deref(),
                ),
                custom_words_epoch: self.spellcheck_settings_epoch,
                custom_words: self.custom_dictionary_words.clone(),
                handle: self.primary_handle.clone(),
            });
        if self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
    }

    pub(crate) fn open_spellcheck_menu_at_cursor(&mut self, tx: &mut Tx) -> bool {
        if !self.spellcheck_enabled {
            return false;
        }
        let tab_id = self.active_tab().id;
        let Some(doc) = self.active_document() else {
            return false;
        };
        let found: Option<(crate::spellcheck::SpellcheckTarget, String, String)> =
            if doc.mode.uses_source_buffer()
                && (doc.edit.focused
                    || tx.focused() == Some("input")
                    || doc.mode == DocumentMode::Source)
            {
                let cursor = doc.edit.focus.min(doc.edit.text.len());
                doc.spellcheck
                    .misspelled_range_at_source(cursor)
                    .and_then(|range| {
                        doc.edit.text.get(range.clone()).map(|w| {
                            (
                                crate::spellcheck::SpellcheckTarget::Source { range },
                                w.to_owned(),
                                "input".to_owned(),
                            )
                        })
                    })
            } else if let Some(block_id) = doc.focused_block {
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| {
                        let edit = b.rich_edit()?;
                        let cursor = edit.focus.min(edit.text.len());
                        let range = doc.spellcheck.misspelled_range_at_block(block_id, cursor)?;
                        let word = edit.text.get(range.clone())?.to_owned();
                        Some((
                            crate::spellcheck::SpellcheckTarget::RichBlock { block_id, range },
                            word,
                            format!("rich-block-{block_id}"),
                        ))
                    })
                    .flatten()
            } else {
                None
            };
        let Some((target, word, anchor_key)) = found else {
            return false;
        };
        let fallback_x = 120.0;
        let fallback_y = TITLEBAR_HEIGHT + 96.0;
        let anchor_for_layout = anchor_key.clone();
        self.open_spellcheck_menu(
            tab_id, target, word, fallback_x, fallback_y, anchor_key, true, tx,
        );
        let req_id = self.spellcheck_menu.as_ref().map(|m| m.suggest_request_id);
        tx.read_layout(anchor_for_layout, move |s: &mut State, rect, _| {
            if let Some([x, y, _, _]) = rect
                && let Some(menu) = &mut s.spellcheck_menu
                && Some(menu.suggest_request_id) == req_id
            {
                menu.x = x + 16.0;
                menu.y = y + 24.0;
            }
        });
        true
    }

    pub(crate) fn dismiss_spellcheck_menu(&mut self, tx: &mut Tx) -> bool {
        let Some(menu) = self.spellcheck_menu.take() else {
            return false;
        };
        let fallback = match menu.target {
            crate::spellcheck::SpellcheckTarget::RichBlock { block_id, .. } => {
                format!("rich-block-{block_id}")
            }
            crate::spellcheck::SpellcheckTarget::Source { .. } => "input".to_owned(),
        };
        self.restore_overlay_focus(OverlayKind::SpellcheckContextMenu, Some(&fallback), tx);
        true
    }

    pub(crate) fn apply_spellcheck_suggestion(&mut self, suggestion: &str, tx: &mut Tx) -> bool {
        let Some(menu) = self.spellcheck_menu.take() else {
            return false;
        };
        let fallback = match &menu.target {
            crate::spellcheck::SpellcheckTarget::RichBlock { block_id, .. } => {
                format!("rich-block-{block_id}")
            }
            crate::spellcheck::SpellcheckTarget::Source { .. } => "input".to_owned(),
        };
        let applied = if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == menu.tab_id)
            && let Some(doc) = tab.as_document_mut()
        {
            match menu.target {
                crate::spellcheck::SpellcheckTarget::RichBlock { block_id, range } => {
                    doc.replace_rich_range_with_undo(block_id, range, suggestion)
                }
                crate::spellcheck::SpellcheckTarget::Source { range } => {
                    doc.replace_source_range_with_undo(range, suggestion, Some(tx))
                }
            }
        } else {
            false
        };
        if applied {
            self.spellcheck_status = Some(crate::spellcheck::SpellcheckStatusEvent::Replaced {
                original: menu.word,
                replacement: suggestion.to_owned(),
            });
            self.spellcheck_status_clear_at = None;
        }
        self.restore_overlay_focus(OverlayKind::SpellcheckContextMenu, Some(&fallback), tx);
        applied
    }

    pub(crate) fn poll_spellcheck(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if self.spellcheck_status.is_some() {
            match self.spellcheck_status_clear_at {
                Some(deadline) if now >= deadline => {
                    self.spellcheck_status = None;
                    self.spellcheck_status_clear_at = None;
                    changed = true;
                }
                Some(deadline) => {
                    tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.0)));
                }
                None => {
                    let deadline = now + 2.0;
                    self.spellcheck_status_clear_at = Some(deadline);
                    tx.wake_after(Duration::from_secs_f64(2.0));
                }
            }
        }
        let completed = self.spellcheck_worker.drain_completed();
        for res in completed {
            match res {
                crate::spellcheck::SpellcheckResult::Suggest {
                    request_id,
                    suggestions,
                } => {
                    if let Some(menu) = &mut self.spellcheck_menu
                        && menu.suggest_request_id == request_id
                    {
                        menu.suggestions = suggestions;
                        menu.loading_suggestions = false;
                        changed = true;
                    }
                }
                crate::spellcheck::SpellcheckResult::Check {
                    tab_id,
                    edit_rev,
                    settings_epoch,
                    mode_tag,
                    ignored_rev,
                    checked_blocks,
                    block_errors,
                    source_errors,
                } => {
                    if !self.spellcheck_enabled || settings_epoch != self.spellcheck_settings_epoch
                    {
                        continue;
                    }
                    let doc_opt = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == tab_id)
                        .and_then(Tab::as_document_mut)
                        .or_else(|| {
                            self.other_windows
                                .values_mut()
                                .flat_map(|slot| slot.tabs.iter_mut())
                                .find(|t| t.id == tab_id)
                                .and_then(Tab::as_document_mut)
                        });
                    if let Some(doc) = doc_opt {
                        let cur_mode_tag = match doc.mode {
                            DocumentMode::Preview => 1u8,
                            DocumentMode::Source => 2u8,
                            DocumentMode::Split => 3u8,
                        };
                        if doc.edit_rev == edit_rev
                            && cur_mode_tag == mode_tag
                            && doc.spellcheck.ignored_rev == ignored_rev
                        {
                            let mut updated = false;
                            if let Some(checked) = checked_blocks {
                                if doc.spellcheck.checked_blocks_epoch != Some(settings_epoch) {
                                    doc.spellcheck.checked_block_revs.clear();
                                    doc.spellcheck.checked_blocks_epoch = Some(settings_epoch);
                                }
                                let mut next_blocks = block_errors.unwrap_or_default();
                                for (block_id, block_rev) in checked {
                                    if doc.spellcheck.in_flight_block_revs.get(&block_id)
                                        == Some(&block_rev)
                                    {
                                        doc.spellcheck.in_flight_block_revs.remove(&block_id);
                                    }
                                    if !doc.blocks.contains_id(block_id) {
                                        continue;
                                    }
                                    let cur_rev =
                                        doc.block_revs.get(&block_id).copied().unwrap_or(0);
                                    if cur_rev != block_rev {
                                        continue;
                                    }
                                    doc.spellcheck
                                        .checked_block_revs
                                        .insert(block_id, block_rev);
                                    if let Some(errs) = next_blocks.remove(&block_id) {
                                        if doc.spellcheck.block_errors.get(&block_id) != Some(&errs)
                                        {
                                            doc.spellcheck.block_errors.insert(block_id, errs);
                                            updated = true;
                                        }
                                    } else if doc
                                        .spellcheck
                                        .block_errors
                                        .remove(&block_id)
                                        .is_some()
                                    {
                                        updated = true;
                                    }
                                }
                            }
                            if let Some(next_source) = source_errors {
                                doc.spellcheck.in_flight_source_key = None;
                                doc.spellcheck.checked_source_key =
                                    Some((edit_rev, settings_epoch, ignored_rev));
                                if doc.spellcheck.source_errors != next_source {
                                    doc.spellcheck.source_errors = next_source;
                                    updated = true;
                                }
                            }
                            let before_err_len = doc.spellcheck.block_errors.len();
                            doc.spellcheck
                                .block_errors
                                .retain(|id, _| doc.blocks.contains_id(*id));
                            doc.spellcheck
                                .checked_block_revs
                                .retain(|id, _| doc.blocks.contains_id(*id));
                            doc.spellcheck
                                .in_flight_block_revs
                                .retain(|id, _| doc.blocks.contains_id(*id));
                            doc.spellcheck.pruned_structure_rev = doc.structure_rev;
                            if doc.spellcheck.block_errors.len() != before_err_len {
                                updated = true;
                            }
                            if updated {
                                doc.spellcheck.results_rev =
                                    doc.spellcheck.results_rev.wrapping_add(1);
                                changed = true;
                            }
                        }
                    }
                }
            }
        }

        if !self.spellcheck_enabled {
            for tab in &mut self.tabs {
                if let Some(doc) = tab.as_document_mut()
                    && doc.spellcheck.clear_results()
                {
                    changed = true;
                }
            }
            return changed;
        }

        struct SharedSpellcheckJobConfig {
            language: String,
            dicts_dir: Option<PathBuf>,
            custom_words: Vec<String>,
            handle: Option<rune::AppHandle<State>>,
        }

        let settings_epoch = self.spellcheck_settings_epoch;
        let viewport_h = self.window_size.map_or(DEFAULT_WINDOW_SIZE.1, |(_, h)| h);
        let mut shared_job_cfg: Option<SharedSpellcheckJobConfig> = None;
        let mut next_wake: Option<f64> = None;

        for tab in &mut self.tabs {
            let tab_id = tab.id;
            let Some(doc) = tab.as_document_mut() else {
                continue;
            };
            if doc.spellcheck.pruned_structure_rev != doc.structure_rev {
                let before_err_len = doc.spellcheck.block_errors.len();
                doc.spellcheck
                    .block_errors
                    .retain(|id, _| doc.blocks.contains_id(*id));
                doc.spellcheck
                    .checked_block_revs
                    .retain(|id, _| doc.blocks.contains_id(*id));
                doc.spellcheck
                    .in_flight_block_revs
                    .retain(|id, _| doc.blocks.contains_id(*id));
                doc.spellcheck.pruned_structure_rev = doc.structure_rev;
                if doc.spellcheck.block_errors.len() != before_err_len {
                    doc.spellcheck.results_rev = doc.spellcheck.results_rev.wrapping_add(1);
                    changed = true;
                }
            }
            let mode_tag = match doc.mode {
                DocumentMode::Preview => 1u8,
                DocumentMode::Source => 2u8,
                DocumentMode::Split => 3u8,
            };
            if doc.spellcheck.checked_blocks_epoch != Some(settings_epoch) {
                doc.spellcheck.checked_block_revs.clear();
                doc.spellcheck.in_flight_block_revs.clear();
                doc.spellcheck.checked_blocks_epoch = Some(settings_epoch);
            }
            let cur_in_flight_key = (
                doc.edit_rev,
                settings_epoch,
                mode_tag,
                doc.spellcheck.ignored_rev,
            );
            if doc
                .spellcheck
                .in_flight_key
                .is_some_and(|k| k != cur_in_flight_key)
            {
                doc.spellcheck.in_flight_block_revs.clear();
                doc.spellcheck.in_flight_source_key = None;
                doc.spellcheck.in_flight_key = None;
            }
            let vis_range = if doc.mode.shows_preview() {
                doc.preview_spellcheck_vis_range(viewport_h)
            } else {
                0..0
            };
            let need_rich = doc.mode.shows_preview()
                && doc.has_dirty_preview_spellcheck_blocks(vis_range.clone(), settings_epoch);
            let source_key = (doc.edit_rev, settings_epoch, doc.spellcheck.ignored_rev);
            let need_source = doc.mode.uses_source_buffer()
                && doc.spellcheck.checked_source_key != Some(source_key)
                && doc.spellcheck.in_flight_source_key != Some(source_key);
            if !need_rich && !need_source {
                doc.spellcheck.debounce_key = None;
                doc.spellcheck.debounce_at = None;
                continue;
            }
            let desired_key = (
                doc.edit_rev,
                settings_epoch,
                mode_tag,
                doc.spellcheck.ignored_rev,
                vis_range.start,
                vis_range.end,
                doc.focused_block,
            );
            if doc.spellcheck.debounce_key != Some(desired_key) {
                doc.spellcheck.debounce_key = Some(desired_key);
                if doc.spellcheck.debounce_at != Some(0.0) {
                    doc.spellcheck.debounce_at =
                        Some(now + crate::spellcheck::SPELLCHECK_DEBOUNCE_SECS);
                }
            }
            let due = doc
                .spellcheck
                .debounce_at
                .unwrap_or(now + crate::spellcheck::SPELLCHECK_DEBOUNCE_SECS);
            if now < due {
                let rem = (due - now).max(0.001);
                next_wake = Some(next_wake.map_or(rem, |prev| prev.min(rem)));
                continue;
            }
            doc.spellcheck.debounce_key = None;
            doc.spellcheck.debounce_at = None;
            let rich_blocks = if need_rich {
                let mut items = Vec::new();
                let mut empty_checked: Vec<(u64, u64)> = Vec::new();
                doc.for_each_preview_spellcheck_block(vis_range, |idx, block_id| {
                    if !doc.blocks.is_rich_at(idx) {
                        return;
                    }
                    let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                    if doc.spellcheck.checked_block_revs.get(&block_id).copied() == Some(block_rev)
                        || doc.spellcheck.in_flight_block_revs.get(&block_id).copied()
                            == Some(block_rev)
                    {
                        return;
                    }
                    doc.blocks.with_block_uncached(idx, |b| {
                        if let Some(edit) = b.rich_edit() {
                            if edit.text.is_empty() {
                                empty_checked.push((block_id, block_rev));
                            } else {
                                items.push(crate::spellcheck::SpellcheckRichBlockInput {
                                    block_id,
                                    block_rev,
                                    text: edit.text.clone(),
                                    marks: edit.marks().to_vec(),
                                });
                            }
                        }
                    });
                });
                let mut empty_cleared = false;
                for (block_id, block_rev) in empty_checked {
                    doc.spellcheck
                        .checked_block_revs
                        .insert(block_id, block_rev);
                    if doc.spellcheck.block_errors.remove(&block_id).is_some() {
                        empty_cleared = true;
                    }
                }
                if empty_cleared {
                    doc.spellcheck.results_rev = doc.spellcheck.results_rev.wrapping_add(1);
                    changed = true;
                }
                if items.is_empty() { None } else { Some(items) }
            } else {
                None
            };
            let source_text = if need_source {
                Some(doc.edit.text.clone())
            } else {
                None
            };
            if rich_blocks.is_none() && source_text.is_none() {
                continue;
            }
            doc.spellcheck.in_flight_key = Some(cur_in_flight_key);
            if let Some(items) = &rich_blocks {
                #[cfg(test)]
                {
                    doc.spellcheck.last_enqueued_rich_block_ids =
                        items.iter().map(|i| i.block_id).collect();
                }
                for item in items {
                    doc.spellcheck
                        .in_flight_block_revs
                        .insert(item.block_id, item.block_rev);
                }
            }
            if source_text.is_some() {
                doc.spellcheck.in_flight_source_key = Some(source_key);
            }
            let cfg = shared_job_cfg.get_or_insert_with(|| SharedSpellcheckJobConfig {
                language: self.spellcheck_language.clone(),
                dicts_dir: crate::spellcheck::dictionaries_dir_from_config(
                    self.config_path.as_deref(),
                ),
                custom_words: self.custom_dictionary_words.clone(),
                handle: self.primary_handle.clone(),
            });
            self.spellcheck_worker
                .enqueue_check(crate::spellcheck::CheckDocumentJob {
                    tab_id,
                    edit_rev: doc.edit_rev,
                    settings_epoch,
                    mode_tag,
                    ignored_rev: doc.spellcheck.ignored_rev,
                    language: cfg.language.clone(),
                    dicts_dir: cfg.dicts_dir.clone(),
                    custom_words: cfg.custom_words.clone(),
                    ignored_words: doc.spellcheck.ignored_words.clone(),
                    rich_blocks,
                    source_text,
                    handle: cfg.handle.clone(),
                });
        }

        if let Some(rem) = next_wake {
            tx.wake_after(Duration::from_secs_f64(rem));
        }
        if self.primary_handle.is_none() && self.spellcheck_worker.has_pending_or_in_flight() {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }

    pub(crate) fn open_files_menu_for_anchor(
        &mut self,
        kind: FilesMenuKind,
        anchor_key: &'static str,
        keyboard: bool,
        tx: &mut Tx,
    ) {
        if self.files_menu.is_some_and(|m| m.kind == kind) {
            self.dismiss_files_menu(tx);
            return;
        }
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.push_overlay_focus(OverlayKind::FilesMenu, anchor_key, keyboard);
        self.files_menu = Some(FilesMenuState {
            kind,
            x: 12.0,
            y: TITLEBAR_HEIGHT + 72.0,
        });
        tx.read_layout(anchor_key, move |s: &mut State, rect, _| {
            if let Some([x, y, _, h]) = rect
                && let Some(menu) = &mut s.files_menu
                && menu.kind == kind
            {
                menu.x = x;
                menu.y = y + h + 4.0;
            }
        });
    }

    pub(crate) fn dismiss_files_menu(&mut self, tx: &mut Tx) -> bool {
        let Some(menu) = self.files_menu.take() else {
            return false;
        };
        let fallback = match menu.kind {
            FilesMenuKind::RecentFolders => "files-folder-switcher",
            FilesMenuKind::NewTemplate => "files-new-template",
        };
        self.restore_overlay_focus(OverlayKind::FilesMenu, Some(fallback), tx);
        true
    }

    pub(crate) fn dismiss_code_lang_picker(&mut self, tx: &mut Tx) -> bool {
        let block_id = self
            .active_document_mut()
            .and_then(|doc| doc.code_lang_picker.take().map(|p| p.block_id));
        let Some(block_id) = block_id else {
            return false;
        };
        crate::code_lang::restore_code_lang_picker_focus(self, block_id, tx);
        true
    }

    pub(crate) fn dismiss_alert_picker(&mut self, tx: &mut Tx) -> bool {
        let block_id = self
            .active_document_mut()
            .and_then(|doc| doc.alert_picker.take());
        let Some(block_id) = block_id else {
            return false;
        };
        let fallback = format!("alert-header-{block_id}");
        self.restore_overlay_focus(OverlayKind::AlertPicker, Some(&fallback), tx);
        true
    }

    pub(crate) fn dismiss_block_menu(&mut self, tx: &mut Tx) -> bool {
        let block_id = self.active_document_mut().and_then(|doc| {
            let idx = doc.block_menu.take()?;
            Some(doc.blocks.id_at(idx))
        });
        let Some(block_id) = block_id else {
            return false;
        };
        let fallback = block_id.map(|id| format!("block-drag-{id}"));
        self.restore_overlay_focus(OverlayKind::BlockMenu, fallback.as_deref(), tx);
        true
    }

    pub(crate) fn dismiss_format_block_picker(&mut self, tx: &mut Tx) -> bool {
        let was_open = self.active_document_mut().is_some_and(|doc| {
            let open = doc.format_block_picker;
            doc.format_block_picker = false;
            open
        });
        if !was_open {
            return false;
        }
        self.restore_overlay_focus(
            OverlayKind::FormatBlockPicker,
            Some("format-block-type"),
            tx,
        );
        true
    }

    pub(crate) fn dismiss_link_popover(&mut self, tx: &mut Tx) -> bool {
        let fallback = self.active_document_mut().and_then(|doc| {
            let lp = doc.link_popover.take()?;
            Some(crate::format::target_widget_key(
                &doc.blocks,
                lp.block_id,
                lp.table_cell,
            ))
        });
        let Some(fallback) = fallback else {
            return false;
        };
        self.restore_overlay_focus(OverlayKind::LinkPopover, Some(&fallback), tx);
        true
    }

    pub(crate) fn open_outline_minimap_keyboard(&mut self, tx: &mut Tx) {
        let first_row = self.active_document().and_then(|doc| {
            let key = doc.active_heading_key()?;
            Some(format!("minimap-row-{key}"))
        });
        let Some(first_row) = first_row else {
            return;
        };
        self.outline_minimap_open = true;
        self.outline_minimap_dismissed_while_hovered = false;
        self.push_overlay_focus(OverlayKind::OutlineMinimap, "outline-minimap", true);
        tx.scroll_key_to(first_row.clone(), 24.0);
        tx.focus_when_shown(first_row, true);
    }

    pub(crate) fn dismiss_outline_minimap(&mut self, tx: &mut Tx) -> bool {
        if !self.outline_minimap_open {
            return false;
        }
        self.outline_minimap_open = false;
        if self.outline_minimap_hovered {
            self.outline_minimap_dismissed_while_hovered = true;
        }
        let had_recorded = self.remove_overlay_focus(OverlayKind::OutlineMinimap);
        if let Some(entry) = had_recorded {
            self.focus_validated_target(entry.trigger_key, entry.keyboard, tx);
        } else if tx.focus_within("outline-minimap-anchor") {
            self.focus_validated_target("outline-minimap".to_owned(), true, tx);
        }
        true
    }

    pub(crate) fn open_command_palette(&mut self, mode: CommandPaletteMode, tx: &mut Tx) {
        if self.updater.has_open_dialog()
            || self.unsaved_confirm.is_some()
            || self.save_conflict.is_some()
            || self.recovery_prompt.is_some()
            || self.settings.is_some()
        {
            return;
        }
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.files_menu = None;
        self.clear_overlay_focus(OverlayKind::FilesMenu);
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        if self.command_palette.is_none() {
            let prior = tx
                .focused()
                .filter(|k| !k.is_empty() && *k != "command-palette-input")
                .map(|k| (k.to_owned(), !Self::is_text_input_focus_key(k)))
                .or_else(|| self.current_find_replace_editor_focus())
                .or_else(|| self.fallback_focus_target());
            if let Some((key, keyboard)) = prior {
                self.push_overlay_focus(OverlayKind::CommandPalette, key, keyboard);
            }
        }
        self.command_palette = Some(CommandPaletteState::new(mode));
        if mode == CommandPaletteMode::Files {
            self.ensure_recursive_file_index();
        }
        self.refresh_command_palette_cache();
        tx.focus("command-palette-input", false);
    }

    pub(crate) fn refresh_command_palette_cache(&mut self) {
        crate::palette::refresh_palette_cache(self);
    }

    pub(crate) fn ensure_command_palette_cache_valid(&mut self) {
        crate::palette::refresh_palette_cache(self);
    }

    pub(crate) fn dismiss_command_palette(&mut self, tx: &mut Tx) -> bool {
        if self.command_palette.is_none() {
            return false;
        }
        self.command_palette = None;
        self.restore_overlay_focus(OverlayKind::CommandPalette, None, tx);
        true
    }

    pub(crate) fn dismiss_top_overlay_on_escape(&mut self, tx: &mut Tx) -> bool {
        if self.dismiss_command_palette(tx) {
            return true;
        }
        if self.dismiss_file_tree_context_menu(tx) {
            return true;
        }
        if self.cancel_file_tree_inline_edit(tx) {
            return true;
        }
        if self.dismiss_tab_context_menu(tx) {
            return true;
        }
        if self.dismiss_spellcheck_menu(tx) {
            return true;
        }
        if self.dismiss_files_menu(tx) {
            return true;
        }
        if self.dismiss_code_lang_picker(tx) {
            return true;
        }
        if self.dismiss_alert_picker(tx) {
            return true;
        }
        if self.dismiss_block_menu(tx) {
            return true;
        }
        if self.dismiss_format_block_picker(tx) {
            return true;
        }
        if self.dismiss_link_popover(tx) {
            return true;
        }
        if self.dismiss_outline_minimap(tx) {
            return true;
        }
        false
    }

    pub(crate) fn close_updater_modals(&mut self) {
        self.updater.dialog = None;
        self.updater.changelog = None;
        self.clear_overlay_focus(OverlayKind::UpdaterDialog);
        self.clear_overlay_focus(OverlayKind::UpdaterChangelog);
    }

    pub(crate) fn open_updater_indicator_dialog(&mut self, tx: &mut Tx) {
        self.command_palette = None;
        self.clear_overlay_focus(OverlayKind::CommandPalette);
        self.settings = None;
        self.clear_overlay_focus(OverlayKind::Settings);
        if matches!(
            self.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ) {
            self.reconcile_all_dirty_flags();
        }
        self.push_overlay_focus(OverlayKind::UpdaterDialog, "update-indicator", true);
        self.updater.open_indicator_dialog(tx);
    }

    pub(crate) fn close_updater_dialog(&mut self, tx: &mut Tx) {
        if matches!(self.updater.phase, updater::UpdatePhase::Restarting { .. }) {
            return;
        }
        self.updater.close_dialog(tx);
        self.restore_overlay_focus(OverlayKind::UpdaterDialog, Some("update-indicator"), tx);
    }

    pub(crate) fn cancel_updater_download(&mut self, tx: &mut Tx) {
        if matches!(self.updater.phase, updater::UpdatePhase::Restarting { .. }) {
            return;
        }
        self.updater.cancel_download(tx);
        self.restore_overlay_focus(OverlayKind::UpdaterDialog, Some("update-indicator"), tx);
    }

    pub(crate) fn start_updater_download(&mut self, tx: &mut Tx) {
        if matches!(self.updater.phase, updater::UpdatePhase::Restarting { .. })
            || self.updater.phase.release().is_none()
        {
            return;
        }
        self.updater.start_download(tx);
        self.restore_overlay_focus(OverlayKind::UpdaterDialog, Some("update-indicator"), tx);
    }

    pub(crate) fn open_unsaved_confirm(&mut self, action: UnsavedConfirmAction) {
        self.command_palette = None;
        self.clear_overlay_focus(OverlayKind::CommandPalette);
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.settings = None;
        self.clear_overlay_focus(OverlayKind::Settings);
        self.save_conflict = None;
        self.clear_overlay_focus(OverlayKind::SaveConflict);
        self.close_updater_modals();
        self.unsaved_confirm = Some(action);
    }

    pub(crate) fn open_unsaved_confirm_with_focus(
        &mut self,
        action: UnsavedConfirmAction,
        tx: &Tx,
    ) {
        self.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
        self.open_unsaved_confirm(action);
    }

    pub(crate) fn open_save_conflict(&mut self, conflict: SaveConflictDialogState) {
        self.command_palette = None;
        self.clear_overlay_focus(OverlayKind::CommandPalette);
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.settings = None;
        self.clear_overlay_focus(OverlayKind::Settings);
        self.unsaved_confirm = None;
        self.clear_overlay_focus(OverlayKind::UnsavedConfirm);
        self.close_updater_modals();
        self.save_conflict = Some(conflict);
    }

    fn clear_paused_pending_after_save(&mut self) {
        if self
            .pending_after_save
            .as_ref()
            .is_some_and(|p| p.paused_for_conflict)
        {
            self.pending_after_save = None;
        }
        for slot in self.other_windows.values_mut() {
            if slot
                .pending_after_save
                .as_ref()
                .is_some_and(|p| p.paused_for_conflict)
            {
                slot.pending_after_save = None;
            }
        }
    }

    fn resume_paused_pending_after_save_with_job(&mut self, tab_id: u64, job_id: u64) {
        if let Some(pending) = self.pending_after_save.as_mut()
            && pending.paused_for_conflict
        {
            pending.paused_for_conflict = false;
            pending.waiting_saves.insert(tab_id, job_id);
        }
        for slot in self.other_windows.values_mut() {
            if let Some(pending) = slot.pending_after_save.as_mut()
                && pending.paused_for_conflict
            {
                pending.paused_for_conflict = false;
                pending.waiting_saves.insert(tab_id, job_id);
            }
        }
    }

    fn resume_paused_pending_after_save_for_save_as(&mut self) {
        if let Some(pending) = self.pending_after_save.as_mut()
            && pending.paused_for_conflict
        {
            pending.paused_for_conflict = false;
            pending.awaiting_save_as = true;
        }
        for slot in self.other_windows.values_mut() {
            if let Some(pending) = slot.pending_after_save.as_mut()
                && pending.paused_for_conflict
            {
                pending.paused_for_conflict = false;
                pending.awaiting_save_as = true;
            }
        }
    }

    pub(crate) fn close_save_conflict(&mut self, tx: &mut Tx) {
        if self.save_conflict.take().is_some() {
            self.clear_paused_pending_after_save();
            self.restore_overlay_focus(OverlayKind::SaveConflict, None, tx);
        }
    }

    pub(crate) fn resolve_save_conflict_overwrite(&mut self, tx: &mut Tx) {
        let Some(conflict) = self.save_conflict.take() else {
            return;
        };
        if let Some(job_id) =
            enqueue_document_save_for_tab_with_options(self, conflict.tab_id, conflict.path, true)
        {
            self.resume_paused_pending_after_save_with_job(conflict.tab_id, job_id);
            if self.primary_handle.is_none() {
                tx.wake_after(Duration::from_millis(16));
            }
        } else {
            self.clear_paused_pending_after_save();
        }
        self.restore_overlay_focus(OverlayKind::SaveConflict, None, tx);
    }

    pub(crate) fn resolve_save_conflict_reload(&mut self, tx: &mut Tx) {
        let Some(conflict) = self.save_conflict.take() else {
            return;
        };
        self.clear_paused_pending_after_save();
        reload_tab_from_disk_force(self, conflict.tab_id, tx);
        self.restore_overlay_focus(OverlayKind::SaveConflict, None, tx);
    }

    pub(crate) fn resolve_save_conflict_save_as(&mut self, tx: &mut Tx) {
        let Some(conflict) = self.save_conflict.take() else {
            return;
        };
        self.restore_overlay_focus(OverlayKind::SaveConflict, None, tx);
        self.resume_paused_pending_after_save_for_save_as();
        request_save_as_for_tab(self, conflict.tab_id, tx);
    }

    pub(crate) fn check_focused_window_freshness(&mut self, window_key: &str, tx: &mut Tx) {
        let wake_handle = self.primary_handle.clone();
        let jobs: Vec<DocumentIoJob> = self.with_window_slot(window_key, |s| {
            s.tabs
                .iter()
                .filter_map(|tab| {
                    let doc = tab.as_document()?;
                    let path = doc.path()?.to_path_buf();
                    Some(DocumentIoJob::CheckFreshness {
                        tab_id: tab.id,
                        path,
                        expected_fingerprint: doc.saved_fingerprint,
                        expected_disk_metadata: doc.disk_metadata,
                        reload_gen: doc.reload_gen,
                        wake_handle: wake_handle.clone(),
                    })
                })
                .collect()
        });
        let enqueued = !jobs.is_empty();
        for job in jobs {
            self.doc_io_worker.enqueue(job);
        }
        if enqueued && self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
    }

    pub(crate) fn reconcile_file_watcher(&mut self) {
        let mut desired: BTreeSet<PathBuf> = BTreeSet::new();
        let mut uncached_files: BTreeSet<PathBuf> = BTreeSet::new();
        let collect_tab_parents =
            |tabs: &[Tab], out: &mut BTreeSet<PathBuf>, uncached: &mut BTreeSet<PathBuf>| {
                for tab in tabs {
                    let Some(doc) = tab.as_document() else {
                        continue;
                    };
                    let Some(path) = doc.path() else {
                        continue;
                    };
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        out.insert(parent.to_path_buf());
                    }
                    if let Some(canon) = doc.canonical_path() {
                        if let Some(parent) = canon.parent().filter(|p| !p.as_os_str().is_empty()) {
                            out.insert(parent.to_path_buf());
                        }
                    } else {
                        uncached.insert(path.to_path_buf());
                    }
                }
            };
        let mut workspace_dirs: BTreeSet<PathBuf> = BTreeSet::new();
        let collect_workspace_dirs =
            |sidebar_open: bool,
             sidebar_mode: SidebarMode,
             tree: &FolderTreeState,
             out: &mut BTreeSet<PathBuf>| {
                let Some(root) = &tree.root else {
                    return;
                };
                let try_insert = |out: &mut BTreeSet<PathBuf>, dir: PathBuf| -> bool {
                    if out.len() >= MAX_WATCHED_WORKSPACE_DIRS {
                        return false;
                    }
                    if !dir.as_os_str().is_empty() && !is_hidden_under_workspace(tree, &dir, None) {
                        out.insert(dir);
                    }
                    out.len() < MAX_WATCHED_WORKSPACE_DIRS
                };
                let _ = try_insert(out, root.clone());
                if let Some(root_canon) = &tree.root_canonical {
                    let _ = try_insert(out, root_canon.clone());
                }
                if let Some(root_canon) = &tree.link_index.root_canonical {
                    let _ = try_insert(out, root_canon.clone());
                }
                if sidebar_open && sidebar_mode == SidebarMode::Files {
                    for dir in &tree.expanded {
                        if !try_insert(out, dir.clone()) {
                            break;
                        }
                        if let Some(dir_canon) = tree.dir_canonical(dir)
                            && !try_insert(out, dir_canon.to_path_buf())
                        {
                            break;
                        }
                    }
                }
                for note in &tree.link_index.notes {
                    if out.len() >= MAX_WATCHED_WORKSPACE_DIRS {
                        break;
                    }
                    if let Some(parent) = note.path.parent().filter(|p| !p.as_os_str().is_empty())
                        && !try_insert(out, parent.to_path_buf())
                    {
                        break;
                    }
                    if let Some(parent) = note
                        .canonical_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        && !try_insert(out, parent.to_path_buf())
                    {
                        break;
                    }
                }
            };

        if self.is_window_open(&self.loaded_window) {
            collect_tab_parents(&self.tabs, &mut desired, &mut uncached_files);
            collect_workspace_dirs(
                self.sidebar_open,
                self.sidebar_mode,
                &self.folder_tree,
                &mut workspace_dirs,
            );
        }
        for (key, slot) in &self.other_windows {
            if !self.is_window_open(key) {
                continue;
            }
            collect_tab_parents(&slot.tabs, &mut desired, &mut uncached_files);
            collect_workspace_dirs(
                slot.sidebar_open,
                self.sidebar_mode,
                &slot.folder_tree,
                &mut workspace_dirs,
            );
        }
        desired.extend(workspace_dirs);

        self.file_watcher
            .sync_watches(desired, uncached_files, self.primary_handle.clone());
    }

    pub(crate) fn check_document_freshness_for_paths(
        &mut self,
        events: &[WatcherEvent],
        tx: &mut Tx,
    ) -> bool {
        if events.is_empty() {
            return false;
        }
        let mut changed_raw: HashSet<&Path> = HashSet::with_capacity(events.len());
        let mut changed_canon: HashSet<&Path> = HashSet::new();
        for event in events {
            let raw = event.path.as_path();
            changed_raw.insert(raw);
            if let Some(canon) = event.canonical_path.as_deref()
                && canon != raw
            {
                changed_canon.insert(canon);
            }
        }
        let wake_handle = self.primary_handle.clone();
        let mut jobs: Vec<DocumentIoJob> = Vec::new();
        let mut seen_tabs: HashSet<u64> = HashSet::new();

        let matches_doc = |doc: &OpenDocument, doc_path: &Path| -> bool {
            let doc_parent = doc_path.parent();
            if changed_raw.contains(doc_path)
                || doc_parent.is_some_and(|parent| changed_raw.contains(parent))
            {
                return true;
            }
            if let Some(dc) = doc.canonical_path() {
                let doc_canon_parent = dc.parent();
                if changed_raw.contains(dc)
                    || doc_canon_parent.is_some_and(|parent| changed_raw.contains(parent))
                    || changed_canon.contains(dc)
                    || doc_canon_parent.is_some_and(|parent| changed_canon.contains(parent))
                {
                    return true;
                }
            } else if changed_canon.contains(doc_path)
                || doc_parent.is_some_and(|parent| changed_canon.contains(parent))
            {
                return true;
            }
            false
        };

        let mut collect_tabs = |tabs: &[Tab]| {
            for tab in tabs {
                if !seen_tabs.insert(tab.id) {
                    continue;
                }
                let Some(doc) = tab.as_document() else {
                    continue;
                };
                let Some(path) = doc.path() else {
                    continue;
                };
                if matches_doc(doc, path) {
                    jobs.push(DocumentIoJob::CheckFreshness {
                        tab_id: tab.id,
                        path: path.to_path_buf(),
                        expected_fingerprint: doc.saved_fingerprint,
                        expected_disk_metadata: doc.disk_metadata,
                        reload_gen: doc.reload_gen,
                        wake_handle: wake_handle.clone(),
                    });
                }
            }
        };

        if self.is_window_open(&self.loaded_window) {
            collect_tabs(&self.tabs);
        }
        for (key, slot) in &self.other_windows {
            if self.is_window_open(key) {
                collect_tabs(&slot.tabs);
            }
        }

        let enqueued = !jobs.is_empty();
        for job in jobs {
            self.doc_io_worker.enqueue(job);
        }
        if enqueued && self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
        enqueued
    }

    pub(crate) fn apply_file_watcher_events(&mut self, tx: &mut Tx) -> bool {
        let events = self.file_watcher.drain_events();
        if events.is_empty() {
            return false;
        }
        let freshness_enqueued = self.check_document_freshness_for_paths(&events, tx);
        if self.link_rewrite_undo.as_ref().is_some_and(|batch| {
            events
                .iter()
                .any(|ev| batch.has_external_modification(&ev.path))
        }) {
            self.link_rewrite_undo = None;
            if let Some(notice) = &mut self.link_rewrite_notice
                && matches!(
                    notice.kind,
                    crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: true }
                )
            {
                notice.kind =
                    crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: false };
            }
        }

        let mut windows_to_refresh: Vec<String> = Vec::new();
        let mut link_actions: Vec<(String, WatcherLinkAction)> = Vec::new();
        {
            let fallback_internal: Vec<PathBuf>;
            let internal_paths: &[PathBuf] =
                if self.internal_watcher_paths_config == self.config_path {
                    &self.internal_watcher_paths
                } else if let Some(cfg_path) = self.config_path.as_deref() {
                    fallback_internal = vec![
                        cfg_path.to_path_buf(),
                        session::session_manifest_path(cfg_path),
                        session::recovery_dir_path(cfg_path),
                    ];
                    &fallback_internal
                } else {
                    &[]
                };

            if self.sidebar_mode == SidebarMode::Files {
                let dir_needs_refresh =
                    |tree: &FolderTreeState, dir: &Path, dir_canon: Option<&Path>| -> bool {
                        folder_dir_needs_refresh(tree, dir, dir_canon, &events, internal_paths)
                    };

                if self.is_window_open(&self.loaded_window) && self.sidebar_open {
                    let root_canon = self.folder_tree.root_canonical.as_deref();
                    let root_match = self
                        .folder_tree
                        .root
                        .as_deref()
                        .is_some_and(|r| dir_needs_refresh(&self.folder_tree, r, root_canon));
                    let expanded_match = self.folder_tree.expanded.iter().any(|d| {
                        dir_needs_refresh(&self.folder_tree, d, self.folder_tree.dir_canonical(d))
                    });
                    if root_match || expanded_match {
                        windows_to_refresh.push(self.loaded_window.clone());
                    }
                }
                for (key, slot) in &self.other_windows {
                    if !self.is_window_open(key) || !slot.sidebar_open {
                        continue;
                    }
                    let root_canon = slot.folder_tree.root_canonical.as_deref();
                    let root_match = slot
                        .folder_tree
                        .root
                        .as_deref()
                        .is_some_and(|r| dir_needs_refresh(&slot.folder_tree, r, root_canon));
                    let expanded_match = slot.folder_tree.expanded.iter().any(|d| {
                        dir_needs_refresh(&slot.folder_tree, d, slot.folder_tree.dir_canonical(d))
                    });
                    if root_match || expanded_match {
                        windows_to_refresh.push(key.clone());
                    }
                }
            }

            if self.is_window_open(&self.loaded_window)
                && let Some(action) = classify_watcher_events_for_link_index(
                    &self.folder_tree,
                    &events,
                    internal_paths,
                )
            {
                link_actions.push((self.loaded_window.clone(), action));
            }
            for (key, slot) in &self.other_windows {
                if !self.is_window_open(key) {
                    continue;
                }
                if let Some(action) = classify_watcher_events_for_link_index(
                    &slot.folder_tree,
                    &events,
                    internal_paths,
                ) {
                    link_actions.push((key.clone(), action));
                }
            }
        }

        let mut folder_refreshed = false;
        for win_key in windows_to_refresh {
            self.with_window_slot(&win_key, |s| {
                s.refresh_folder_tree();
            });
            folder_refreshed = true;
        }

        let mut link_index_enqueued = false;
        for (win_key, action) in link_actions {
            self.with_window_slot(&win_key, |s| match action {
                WatcherLinkAction::FullScan => {
                    s.enqueue_link_index_full_scan();
                    link_index_enqueued = true;
                }
                WatcherLinkAction::RefreshFiles(files) => {
                    if !s.folder_tree.link_index.loaded {
                        if !s.folder_tree.link_index.loading {
                            s.enqueue_link_index_full_scan();
                            link_index_enqueued = true;
                        }
                    } else {
                        for (path, canon) in files {
                            s.refresh_link_index_for_file_in_current_window(&path, canon);
                        }
                        link_index_enqueued = true;
                    }
                }
            });
        }
        if link_index_enqueued && self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }

        freshness_enqueued || folder_refreshed || link_index_enqueued
    }

    pub(crate) fn close_settings(&mut self, tx: &mut Tx) {
        if self.settings.take().is_some() {
            self.restore_overlay_focus(OverlayKind::Settings, None, tx);
        }
    }

    pub(crate) fn close_unsaved_confirm(&mut self, tx: &mut Tx) {
        if self.unsaved_confirm.take().is_some() {
            self.pending_after_save = None;
            self.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
    }

    pub(crate) fn open_settings(&mut self) {
        self.commit_active_document_block();
        self.command_palette = None;
        self.clear_overlay_focus(OverlayKind::CommandPalette);
        self.tab_context_menu = None;
        self.clear_overlay_focus(OverlayKind::TabContextMenu);
        self.unsaved_confirm = None;
        self.save_conflict = None;
        self.pending_after_save = None;
        self.clear_overlay_focus(OverlayKind::UnsavedConfirm);
        self.clear_overlay_focus(OverlayKind::SaveConflict);
        self.close_updater_modals();
        settings::preload_system_fonts(self.primary_handle.clone());
        let setting = self.default_editor_worker.is_setting();
        self.settings = Some(SettingsDialogState {
            default_editor: settings::DefaultEditorUiState {
                status: self.default_editor_last_status,
                checking: !setting,
                setting,
                feedback: None,
                error_details_open: false,
            },
            attachment_subfolder_edit: rune::TextEdit::new(&self.attachments.subfolder),
            ..SettingsDialogState::default()
        });
        if !setting {
            let wake = self.default_editor_wake();
            self.default_editor_worker.submit(
                default_editor::DefaultEditorRequestKind::CheckStatus,
                Arc::clone(&self.default_editor_backend),
                wake,
            );
        }
    }

    pub(crate) fn refresh_default_editor_status(&mut self) {
        if self.default_editor_worker.is_setting() {
            return;
        }
        let Some(dialog) = &mut self.settings else {
            return;
        };
        dialog.default_editor.checking = true;
        let wake = self.default_editor_wake();
        self.default_editor_worker.submit(
            default_editor::DefaultEditorRequestKind::CheckStatus,
            Arc::clone(&self.default_editor_backend),
            wake,
        );
    }

    pub(crate) fn set_as_default_md_editor(&mut self) {
        if self.default_editor_worker.is_setting() {
            return;
        }
        if let Some(dialog) = &mut self.settings {
            dialog.default_editor.setting = true;
            dialog.default_editor.checking = false;
            dialog.default_editor.feedback = None;
            dialog.default_editor.error_details_open = false;
        }
        let wake = self.default_editor_wake();
        self.default_editor_worker.submit(
            default_editor::DefaultEditorRequestKind::SetAsDefault,
            Arc::clone(&self.default_editor_backend),
            wake,
        );
    }

    pub(crate) fn poll_default_editor(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Some(resp) = self.default_editor_worker.try_recv() {
            if resp.generation != self.default_editor_worker.latest_generation() {
                continue;
            }
            match resp.kind {
                default_editor::DefaultEditorResponseKind::Status(status) => {
                    self.default_editor_last_status = Some(status);
                    if let Some(dialog) = &mut self.settings {
                        dialog.default_editor.status = Some(status);
                        dialog.default_editor.checking = false;
                        dialog.default_editor.setting = false;
                        if status == default_editor::DefaultEditorStatus::Default {
                            dialog.default_editor.feedback = None;
                        }
                    }
                    changed = true;
                }
                default_editor::DefaultEditorResponseKind::SetResult { outcome, status } => {
                    self.default_editor_last_status = Some(status);
                    if let Some(dialog) = &mut self.settings {
                        dialog.default_editor.status = Some(status);
                        dialog.default_editor.checking = false;
                        dialog.default_editor.setting = false;
                        dialog.default_editor.error_details_open = false;
                        dialog.default_editor.feedback = match outcome {
                            Ok(default_editor::SetDefaultOutcome::SetImmediately)
                            | Ok(default_editor::SetDefaultOutcome::Unsupported) => None,
                            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings) => {
                                if status == default_editor::DefaultEditorStatus::Default {
                                    None
                                } else {
                                    Some(settings::DefaultEditorFeedback::OpenedSystemSettings)
                                }
                            }
                            Err(err) => Some(settings::DefaultEditorFeedback::Failed(err)),
                        };
                    }
                    changed = true;
                }
            }
        }
        if changed {
            tx.animated();
        } else if self.default_editor_worker.is_in_flight() && self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn flush_default_editor_for_test(&self) {
        self.default_editor_worker.flush_for_test();
    }

    pub(crate) fn push_error(&mut self, error: AppError) -> u64 {
        self.errors.push(error)
    }

    pub(crate) fn retry_error_banner(&mut self, id: u64, tx: &mut Tx) {
        let Some(error) = self.errors.get(id).map(|item| item.error.clone()) else {
            return;
        };
        self.errors.dismiss(id);
        match error {
            AppError::ReadFile {
                path,
                tab_id,
                is_reload,
                ..
            } => {
                if is_reload {
                    let target_tab = tab_id.unwrap_or_else(|| self.active_tab().id);
                    reload_tab_from_disk_force(self, target_tab, tx);
                } else {
                    load_file(self, &path);
                }
            }
            AppError::SaveFile { path, tab_id, .. } => {
                write_document_to_path_for_tab(self, tab_id, path);
            }
            AppError::OpenDialog { .. } => {
                request_open_file(self, tx);
            }
            AppError::SaveDialog { tab_id, .. } => {
                request_save_as_for_tab(self, tab_id, tx);
            }
            AppError::SaveClipboardImage { tab_id, .. } => {
                request_save_as_for_tab(self, tab_id, tx);
            }
            AppError::CreateFile { .. } => {
                self.create_file_in_root();
            }
            AppError::OpenFolder { .. }
            | AppError::DropImageRequiresOpenDoc
            | AppError::DropMixedImagesSkipped
            | AppError::PasteImageTargetGone { .. }
            | AppError::FileTreeOp { .. } => {}
            AppError::ExportDocument {
                path,
                format,
                tab_id,
                ..
            } => {
                #[cfg(test)]
                let _ = enqueue_export_for_tab(self, tab_id, format, path, None);
                #[cfg(not(test))]
                let _ = enqueue_export_for_tab(self, tab_id, format, path);
            }
            AppError::AutoSaveConflict { tab_id, .. } => {
                request_save_as_for_tab(self, tab_id, tx);
            }
        }
    }

    pub(crate) fn save_as_from_error_banner(&mut self, id: u64, tx: &mut Tx) {
        let Some(tab_id) = self
            .errors
            .get(id)
            .and_then(|item| item.error.save_as_tab_id())
        else {
            return;
        };
        self.errors.dismiss(id);
        request_save_as_for_tab(self, tab_id, tx);
    }

    pub(crate) fn open_another_from_error_banner(&mut self, id: u64, tx: &mut Tx) {
        self.errors.dismiss(id);
        request_open_file(self, tx);
    }

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn reset_to_empty(&mut self) {
        self.tabs = vec![Tab::empty(1)];
        self.active = 0;
        self.next_tab_id = 2;
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        self.errors.clear();
    }

    pub(crate) fn new_empty_tab(&mut self) {
        self.commit_active_document_block();
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        let id = self.alloc_tab_id();
        self.tabs.push(Tab::empty(id));
        if self.focused_pane == ActivePane::Secondary && self.has_secondary_pane() {
            self.secondary_tab_id = Some(id);
        } else {
            self.active = self.tabs.len() - 1;
        }
        self.sanitize_dual_pane_state();
    }

    pub(crate) fn select_tab_by_id(&mut self, id: &str) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        if let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) {
            self.commit_active_document_block();
            let clicked_tab_id = self.tabs[idx].id;
            if self.has_secondary_pane() {
                if self.focused_pane == ActivePane::Secondary {
                    if idx == self.active {
                        self.focused_pane = ActivePane::Primary;
                    } else {
                        self.secondary_tab_id = Some(clicked_tab_id);
                    }
                } else if self.secondary_tab_id == Some(clicked_tab_id) {
                    self.focused_pane = ActivePane::Secondary;
                } else {
                    self.active = idx;
                }
            } else {
                self.active = idx;
            }
            self.sanitize_dual_pane_state();
            if self.sidebar_open
                && self.sidebar_mode == SidebarMode::Outline
                && let Some(doc) = self.active_document_mut()
                && doc.mode == DocumentMode::Source
            {
                doc.refresh_source_headings_if_dirty();
            }
            self.sync_active_document_text_scale();
            self.sync_auto_folder_root();
        }
    }

    pub(crate) fn close_tab_by_id(&mut self, id: &str) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if let Some(doc) = self.tabs[idx].as_document() {
            let draft_id = doc.recovery_id.clone();
            self.delete_recovery_draft_by_id(&draft_id);
        }
        let closing_tab_id = self.tabs[idx].id;
        if self.tabs.len() > 1 {
            self.tabs.remove(idx);
            self.clear_tab_io_activity(closing_tab_id);
            if self.secondary_tab_id == Some(closing_tab_id) {
                self.secondary_tab_id = None;
                self.focused_pane = ActivePane::Primary;
            }
            if idx < self.active {
                self.active -= 1;
            } else if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            }
            self.sanitize_dual_pane_state();
            self.sync_active_document_text_scale();
            self.errors.clear_for_tab_save(closing_tab_id);
            self.mark_session_manifest_dirty();
        } else if !self.tabs[0].is_empty() {
            self.tabs[0].content = TabContent::Empty;
            self.clear_tab_io_activity(closing_tab_id);
            self.active = 0;
            self.secondary_tab_id = None;
            self.focused_pane = ActivePane::Primary;
            self.sanitize_dual_pane_state();
            self.errors.clear_for_tab_save(closing_tab_id);
            self.mark_session_manifest_dirty();
        }
        self.reconcile_file_watcher();
    }

    pub(crate) fn close_other_tabs(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if self.tabs.len() <= 1 {
            return;
        }
        if self.active != idx {
            self.commit_active_document_block();
        }
        let keep = self.tabs.remove(idx);
        let removed: Vec<(u64, Option<String>)> = self
            .tabs
            .drain(..)
            .map(|t| (t.id, t.as_document().map(|d| d.recovery_id.clone())))
            .collect();
        for (removed_id, _) in &removed {
            self.clear_tab_io_activity(*removed_id);
        }
        self.tabs.push(keep);
        self.active = 0;
        self.secondary_tab_id = None;
        self.focused_pane = ActivePane::Primary;
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        for (_, draft_id) in removed {
            if let Some(draft_id) = draft_id {
                self.delete_recovery_draft_by_id(&draft_id);
            }
        }
        self.mark_session_manifest_dirty();
        self.reconcile_file_watcher();
    }

    pub(crate) fn close_tabs_to_left(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if idx == 0 {
            return;
        }
        if self.active < idx {
            self.commit_active_document_block();
        }
        let removed: Vec<(u64, Option<String>)> = self
            .tabs
            .drain(0..idx)
            .map(|t| (t.id, t.as_document().map(|d| d.recovery_id.clone())))
            .collect();
        for (removed_id, _) in &removed {
            self.clear_tab_io_activity(*removed_id);
        }
        self.active = self.active.saturating_sub(idx);
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        for (_, draft_id) in removed {
            if let Some(draft_id) = draft_id {
                self.delete_recovery_draft_by_id(&draft_id);
            }
        }
        self.mark_session_manifest_dirty();
        self.reconcile_file_watcher();
    }

    pub(crate) fn close_tabs_to_right(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if idx + 1 >= self.tabs.len() {
            return;
        }
        if self.active > idx {
            self.commit_active_document_block();
        }
        let removed: Vec<(u64, Option<String>)> = self
            .tabs
            .drain(idx + 1..)
            .map(|t| (t.id, t.as_document().map(|d| d.recovery_id.clone())))
            .collect();
        for (removed_id, _) in &removed {
            self.clear_tab_io_activity(*removed_id);
        }
        self.active = self.active.min(idx);
        self.sanitize_dual_pane_state();
        self.sync_active_document_text_scale();
        for (_, draft_id) in removed {
            if let Some(draft_id) = draft_id {
                self.delete_recovery_draft_by_id(&draft_id);
            }
        }
        self.mark_session_manifest_dirty();
        self.reconcile_file_watcher();
    }

    pub(crate) fn affected_tab_ids(&self, action: UnsavedConfirmAction) -> Vec<u64> {
        match action {
            UnsavedConfirmAction::CloseTab(id) => {
                if self.tabs.len() == 1 && self.tabs[0].is_empty() {
                    Vec::new()
                } else {
                    self.tabs
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| vec![t.id])
                        .unwrap_or_default()
                }
            }
            UnsavedConfirmAction::CloseOtherTabs(id) => {
                if self.tabs.iter().any(|t| t.id == id) {
                    self.tabs
                        .iter()
                        .filter(|t| t.id != id)
                        .map(|t| t.id)
                        .collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseTabsToLeft(id) => {
                if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs[..idx].iter().map(|t| t.id).collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseTabsToRight(id) => {
                if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs[idx + 1..].iter().map(|t| t.id).collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseWindow
            | UnsavedConfirmAction::QuitApp
            | UnsavedConfirmAction::RestartForUpdate => self.tabs.iter().map(|t| t.id).collect(),
            UnsavedConfirmAction::ReloadTab(id) => self
                .tabs
                .iter()
                .find(|t| t.id == id)
                .map(|t| vec![t.id])
                .unwrap_or_default(),
        }
    }

    pub(crate) fn should_use_async_doc_io(&self) -> bool {
        #[cfg(test)]
        {
            self.primary_handle.is_some() || self.force_async_doc_io
        }
        #[cfg(not(test))]
        {
            self.primary_handle.is_some()
        }
    }

    pub(crate) fn begin_open_batch(&mut self) -> u64 {
        let id = self.next_open_batch_id;
        self.next_open_batch_id = self.next_open_batch_id.wrapping_add(1).max(1);
        self.pending_open_batches
            .insert(id, OpenBatchState::default());
        id
    }

    pub(crate) fn note_open_batch_enqueued(&mut self, batch_id: u64) {
        if let Some(batch) = self.pending_open_batches.get_mut(&batch_id) {
            batch.remaining += 1;
        }
    }

    pub(crate) fn note_open_batch_sync_loaded(&mut self, batch_id: u64) {
        if let Some(batch) = self.pending_open_batches.get_mut(&batch_id) {
            batch.loaded_any = true;
        }
    }

    pub(crate) fn finish_open_batch_enqueue(&mut self, batch_id: u64) {
        let should_finalize = self
            .pending_open_batches
            .get(&batch_id)
            .is_some_and(|b| b.remaining == 0);
        if should_finalize
            && let Some(batch) = self.pending_open_batches.remove(&batch_id)
            && batch.loaded_any
        {
            self.persist_config();
        }
    }

    pub(crate) fn complete_open_batch_item(&mut self, batch_id: u64, loaded: bool) {
        let should_finalize = if let Some(batch) = self.pending_open_batches.get_mut(&batch_id) {
            if loaded {
                batch.loaded_any = true;
            }
            batch.remaining = batch.remaining.saturating_sub(1);
            batch.remaining == 0
        } else {
            false
        };
        if should_finalize
            && let Some(batch) = self.pending_open_batches.remove(&batch_id)
            && batch.loaded_any
        {
            self.persist_config();
        }
    }

    pub(crate) fn is_window_opening(&self, window_key: &str) -> bool {
        self.io_activity
            .open_by_window
            .get(window_key)
            .is_some_and(|&n| n > 0)
    }

    pub(crate) fn is_current_window_opening(&self) -> bool {
        self.is_window_opening(&self.loaded_window)
    }

    pub(crate) fn start_open_job(&mut self, window_key: &str) {
        IoActivityState::inc_window(&mut self.io_activity.open_by_window, window_key);
    }

    pub(crate) fn finish_open_job(&mut self, window_key: &str) -> bool {
        IoActivityState::dec_window(&mut self.io_activity.open_by_window, window_key)
    }

    pub(crate) fn clear_window_open_activity(&mut self, window_key: &str) {
        self.io_activity.open_by_window.remove(window_key);
    }

    pub(crate) fn is_tab_reloading(&self, tab_id: u64) -> bool {
        self.io_activity
            .reload_by_tab
            .get(&tab_id)
            .is_some_and(|&n| n > 0)
    }

    pub(crate) fn is_tab_saving(&self, tab_id: u64) -> bool {
        self.io_activity
            .save_by_tab
            .get(&tab_id)
            .is_some_and(|&n| n > 0)
    }

    pub(crate) fn is_tab_image_saving(&self, tab_id: u64) -> bool {
        self.io_activity
            .image_save_by_tab
            .get(&tab_id)
            .is_some_and(|&n| n > 0)
    }

    pub(crate) fn is_tab_export_job_active(&self, tab_id: u64, kind: ExportJobKind) -> bool {
        self.io_activity
            .export_by_tab
            .get(&(tab_id, kind))
            .is_some_and(|&n| n > 0)
    }

    pub(crate) fn is_tab_exporting(&self, tab_id: u64, format: ExportFormat) -> bool {
        self.is_tab_export_job_active(tab_id, ExportJobKind::Export(format))
    }

    pub(crate) fn is_tab_printing(&self, tab_id: u64) -> bool {
        self.is_tab_export_job_active(tab_id, ExportJobKind::Print)
    }

    pub(crate) fn is_tab_exporting_any(&self, tab_id: u64) -> bool {
        self.is_tab_exporting(tab_id, ExportFormat::Html)
            || self.is_tab_exporting(tab_id, ExportFormat::Pdf)
            || self.is_tab_printing(tab_id)
    }

    pub(crate) fn is_tab_busy(&self, tab_id: u64) -> bool {
        self.is_tab_reloading(tab_id)
            || self.is_tab_saving(tab_id)
            || self.is_tab_image_saving(tab_id)
            || self.is_tab_exporting_any(tab_id)
    }

    pub(crate) fn is_tab_saved_recently(&self, tab_id: u64, edit_rev: u64) -> bool {
        self.io_activity
            .saved_badge_by_tab
            .get(&tab_id)
            .is_some_and(|badge| badge.edit_rev == edit_rev)
    }

    pub(crate) fn start_reload_job(&mut self, tab_id: u64) {
        self.io_activity.saved_badge_by_tab.remove(&tab_id);
        IoActivityState::inc_tab(&mut self.io_activity.reload_by_tab, tab_id);
    }

    pub(crate) fn finish_reload_job(&mut self, tab_id: u64) -> bool {
        IoActivityState::dec_tab(&mut self.io_activity.reload_by_tab, tab_id)
    }

    pub(crate) fn start_save_job(&mut self, tab_id: u64) {
        self.io_activity.saved_badge_by_tab.remove(&tab_id);
        IoActivityState::inc_tab(&mut self.io_activity.save_by_tab, tab_id);
    }

    pub(crate) fn finish_save_job(&mut self, tab_id: u64) -> bool {
        IoActivityState::dec_tab(&mut self.io_activity.save_by_tab, tab_id)
    }

    pub(crate) fn start_image_save_job(&mut self, tab_id: u64) {
        IoActivityState::inc_tab(&mut self.io_activity.image_save_by_tab, tab_id);
    }

    pub(crate) fn finish_image_save_job(&mut self, tab_id: u64) -> bool {
        IoActivityState::dec_tab(&mut self.io_activity.image_save_by_tab, tab_id)
    }

    pub(crate) fn start_export_job(&mut self, tab_id: u64, kind: ExportJobKind) {
        *self
            .io_activity
            .export_by_tab
            .entry((tab_id, kind))
            .or_insert(0) += 1;
    }

    pub(crate) fn finish_export_job(&mut self, tab_id: u64, kind: ExportJobKind) -> bool {
        let Some(count) = self.io_activity.export_by_tab.get_mut(&(tab_id, kind)) else {
            return false;
        };
        if *count <= 1 {
            self.io_activity.export_by_tab.remove(&(tab_id, kind));
        } else {
            *count -= 1;
        }
        true
    }

    pub(crate) fn clear_tab_io_activity(&mut self, tab_id: u64) {
        self.io_activity.reload_by_tab.remove(&tab_id);
        self.io_activity.save_by_tab.remove(&tab_id);
        self.io_activity.image_save_by_tab.remove(&tab_id);
        self.io_activity
            .export_by_tab
            .remove(&(tab_id, ExportJobKind::Export(ExportFormat::Html)));
        self.io_activity
            .export_by_tab
            .remove(&(tab_id, ExportJobKind::Export(ExportFormat::Pdf)));
        self.io_activity
            .export_by_tab
            .remove(&(tab_id, ExportJobKind::Print));
        self.io_activity.saved_badge_by_tab.remove(&tab_id);
    }

    pub(crate) fn poll_saved_tab_badges(&mut self, now: f64, tx: &mut Tx) -> bool {
        if self.io_activity.saved_badge_by_tab.is_empty() {
            return false;
        }
        let mut to_remove = Vec::new();
        let tab_ids: Vec<u64> = self
            .io_activity
            .saved_badge_by_tab
            .keys()
            .copied()
            .collect();
        for tab_id in tab_ids {
            let valid = self
                .find_tab_any_window(tab_id)
                .and_then(Tab::as_document)
                .is_some_and(|doc| {
                    !doc.is_dirty()
                        && self
                            .io_activity
                            .saved_badge_by_tab
                            .get(&tab_id)
                            .is_some_and(|b| b.edit_rev == doc.edit_rev)
                });
            if !valid {
                to_remove.push(tab_id);
                continue;
            }
            if let Some(badge) = self.io_activity.saved_badge_by_tab.get_mut(&tab_id) {
                match badge.clear_at {
                    None => {
                        let due = now + TAB_SAVED_BADGE_SECS;
                        badge.clear_at = Some(due);
                        tx.wake_at(due);
                    }
                    Some(due) if now >= due => {
                        to_remove.push(tab_id);
                    }
                    Some(_) => {}
                }
            }
        }
        let changed = !to_remove.is_empty();
        for tab_id in to_remove {
            self.io_activity.saved_badge_by_tab.remove(&tab_id);
        }
        changed
    }

    pub(crate) fn apply_completed_document_io(&mut self, tx: &mut Tx) -> bool {
        let results = self.doc_io_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        for res in results {
            match res {
                DocumentIoResult::Open {
                    path,
                    window_key,
                    scope,
                    persist,
                    outcome,
                } => {
                    let opening_cleared = self.finish_open_job(&window_key);
                    if opening_cleared && self.is_window_open(&window_key) {
                        changed = true;
                    }
                    if scope == OpenScope::AcrossWindows
                        && let Ok(ref doc) = outcome
                        && let Some((matched_win_key, tab_idx)) =
                            self.find_open_file_cached_across_windows(&path, doc.canonical_path())
                    {
                        let opened_canonical = doc.canonical_path().map(Path::to_path_buf);
                        let pending_nav = if self.is_window_open(&window_key) {
                            self.with_window_slot(&window_key, |s| {
                                s.take_matching_pending_navigation(
                                    &path,
                                    opened_canonical.as_deref(),
                                )
                            })
                        } else {
                            None
                        };
                        self.with_window_slot(&matched_win_key, |s| {
                            s.tab_context_menu = None;
                            s.outline_drag = None;
                            s.outline_minimap_open = false;
                            if s.active != tab_idx {
                                s.commit_active_document_block();
                                s.active = tab_idx;
                                s.sync_active_document_text_scale();
                            }
                            s.errors.clear_for_path(&path);
                            if let Some(nav) = pending_nav {
                                s.apply_navigation_if_active_matches(
                                    nav,
                                    Some((&path, opened_canonical.as_deref())),
                                    tx,
                                );
                            } else {
                                s.apply_pending_navigation_for_open(
                                    &path,
                                    opened_canonical.as_deref(),
                                    tx,
                                );
                            }
                        });
                        self.note_window_focus(&matched_win_key);
                        tx.focus_window(matched_win_key);
                        if let OpenPersistPolicy::Batch(batch_id) = persist {
                            self.complete_open_batch_item(batch_id, false);
                        }
                        changed = true;
                        continue;
                    }
                    if !self.is_window_open(&window_key) {
                        if let OpenPersistPolicy::Batch(batch_id) = persist {
                            self.complete_open_batch_item(batch_id, false);
                        }
                        continue;
                    }
                    let (loaded, pruned_recent) =
                        self.with_window_slot(&window_key, |s| match outcome {
                            Ok(doc) => {
                                let opened_canonical = doc.canonical_path().map(Path::to_path_buf);
                                s.outline_drag = None;
                                s.outline_minimap_open = false;
                                s.open_document_in_tab(*doc);
                                s.errors.clear_for_path(&path);
                                record_recent(&mut s.recent, path.clone());
                                s.apply_pending_navigation_for_open(
                                    &path,
                                    opened_canonical.as_deref(),
                                    tx,
                                );
                                (true, false)
                            }
                            Err(e) => {
                                s.clear_pending_navigation_for_path(&path);
                                let pruned = e.kind() == std::io::ErrorKind::NotFound
                                    && prune_recent_path(&mut s.recent, &path);
                                s.push_error(AppError::read_file(path, &e, None, false));
                                (false, pruned)
                            }
                        });
                    match persist {
                        OpenPersistPolicy::None => {
                            if pruned_recent {
                                self.persist_config();
                            }
                        }
                        OpenPersistPolicy::Immediate => {
                            if loaded || pruned_recent {
                                self.persist_config();
                            }
                        }
                        OpenPersistPolicy::Batch(batch_id) => {
                            self.complete_open_batch_item(batch_id, loaded || pruned_recent);
                        }
                    }
                    changed = true;
                }
                DocumentIoResult::Reload {
                    tab_id,
                    path,
                    canonical_path,
                    expected_mode,
                    expected_edit_rev,
                    generation,
                    manual,
                    outcome,
                } => {
                    let reload_cleared = self.finish_reload_job(tab_id);
                    let Some(win_key) = self.find_window_for_tab(tab_id) else {
                        continue;
                    };
                    if !self.is_window_open(&win_key) {
                        continue;
                    }
                    if reload_cleared {
                        changed = true;
                    }
                    let (applied, retired) = self.with_window_slot(&win_key, |s| {
                        let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
                            return (false, None);
                        };
                        let effective_scale = s.effective_text_scale();
                        let Some(doc) = s.tabs[tab_idx].as_document_mut() else {
                            return (false, None);
                        };
                        if doc.reload_gen != generation
                            || doc.path().is_none_or(|p| {
                                !crate::windows::cached_paths_match(
                                    p,
                                    doc.canonical_path(),
                                    &path,
                                    canonical_path.as_deref(),
                                )
                            })
                        {
                            return (false, None);
                        }
                        if doc.mode != expected_mode || doc.edit_rev != expected_edit_rev {
                            if manual {
                                doc.notice = Some(DocumentNotice::ReloadSkipped);
                                return (true, None);
                            }
                            if let Ok(prepared) = outcome
                                && doc.is_dirty()
                                && doc.dismissed_external_fingerprint
                                    != Some(prepared.saved_fingerprint)
                            {
                                doc.notice = Some(DocumentNotice::ExternalChange {
                                    disk_fingerprint: prepared.saved_fingerprint,
                                    disk_metadata: prepared.disk_metadata,
                                });
                                return (true, None);
                            }
                            return (false, None);
                        }
                        let retired = match outcome {
                            Ok(prepared) => {
                                let retired =
                                    doc.apply_prepared_reload_for_scale(*prepared, effective_scale);
                                if doc.mode == DocumentMode::Source {
                                    doc.flush_source_metadata(true);
                                }
                                doc.canonical_path = canonical_path;
                                if doc.find_replace_open() {
                                    doc.scroll_to_current_find_match(tx);
                                }
                                s.errors.clear_for_path(&path);
                                retired
                            }
                            Err(e) => {
                                s.push_error(AppError::read_file(path, &e, Some(tab_id), true));
                                None
                            }
                        };
                        (true, retired)
                    });
                    if let Some(retired) = retired {
                        self.doc_io_worker
                            .enqueue(DocumentIoJob::DropRetired(Box::new(retired)));
                    }
                    if applied {
                        changed = true;
                    }
                }
                DocumentIoResult::Freshness {
                    tab_id,
                    path,
                    reload_gen,
                    status,
                } => {
                    let Some(win_key) = self.find_window_for_tab(tab_id) else {
                        continue;
                    };
                    if !self.is_window_open(&win_key) {
                        continue;
                    }
                    let freshness_changed = self.with_window_slot(&win_key, |s| {
                        let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
                            return false;
                        };
                        let Some(doc) = s.tabs[tab_idx].as_document_mut() else {
                            return false;
                        };
                        if doc.reload_gen != reload_gen || doc.path() != Some(path.as_path()) {
                            return false;
                        }
                        match status {
                            FreshnessStatus::Unchanged { disk_metadata } => {
                                doc.disk_metadata = Some(disk_metadata);
                                if matches!(doc.notice, Some(DocumentNotice::ExternalChange { .. }))
                                {
                                    doc.notice = None;
                                    true
                                } else {
                                    false
                                }
                            }
                            FreshnessStatus::Changed {
                                disk_fingerprint,
                                disk_metadata,
                            } => {
                                if !doc.is_dirty() {
                                    reload_tab_from_disk_force_with_manual(s, tab_id, false, tx)
                                } else if doc.dismissed_external_fingerprint
                                    != Some(disk_fingerprint)
                                {
                                    let next_notice = DocumentNotice::ExternalChange {
                                        disk_fingerprint,
                                        disk_metadata: Some(disk_metadata),
                                    };
                                    if doc.notice.as_ref() != Some(&next_notice) {
                                        doc.notice = Some(next_notice);
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            }
                        }
                    });
                    if freshness_changed {
                        changed = true;
                    }
                }
                DocumentIoResult::ConflictDiff { tab_id, path, diff } => {
                    let Some(win_key) = self.find_window_for_tab(tab_id) else {
                        continue;
                    };
                    if !self.is_window_open(&win_key) {
                        continue;
                    }
                    let opened = self.with_window_slot(&win_key, |s| {
                        if s.save_conflict.is_some() {
                            return false;
                        }
                        let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
                            return false;
                        };
                        let Some(doc) = s.tabs[tab_idx].as_document() else {
                            return false;
                        };
                        if doc.path() != Some(path.as_path()) {
                            return false;
                        }
                        s.open_save_conflict(SaveConflictDialogState::with_diff(
                            tab_id, path, diff,
                        ));
                        true
                    });
                    if opened {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.reconcile_file_watcher();
        }
        changed
    }

    pub(crate) fn apply_completed_exports(&mut self, tx: &mut Tx) -> bool {
        let results = self.export_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let lang = self.appearance.language;
        for res in results {
            let _ = self.finish_export_job(res.tab_id, res.kind);
            let error_format = match res.kind {
                ExportJobKind::Export(format) => format,
                ExportJobKind::Print => ExportFormat::Html,
            };
            let target_window = self
                .find_window_for_tab(res.tab_id)
                .unwrap_or_else(|| res.window_key.clone());
            let open_print_target = match &res.outcome {
                ExportOutcome::PrintReady { html_path } => {
                    Some((html_path.clone(), file_path_to_uri(html_path)))
                }
                _ => None,
            };
            let apply_to = |s: &mut State| match &res.outcome {
                ExportOutcome::Exported { path, .. } => {
                    s.errors.clear_for_export(res.tab_id);
                    let base = export_succeeded_message(lang, &file_name(path));
                    let message = match &res.css_fallback {
                        Some(fallback) => {
                            format!("{base} {}", export_css_fallback_notice(lang, fallback))
                        }
                        None => base,
                    };
                    s.export_notice = Some(ExportNotice::completed(message, Some(path.clone())));
                }
                ExportOutcome::PdfFallbackReady { html_path } => {
                    s.errors.clear_for_export(res.tab_id);
                    let base = export_pdf_fallback_message(lang, &file_name(html_path));
                    let message = match &res.css_fallback {
                        Some(fallback) => {
                            format!("{base} {}", export_css_fallback_notice(lang, fallback))
                        }
                        None => base,
                    };
                    s.export_notice = Some(ExportNotice::pdf_fallback(message, html_path.clone()));
                }
                ExportOutcome::PrintReady { html_path } => {
                    s.errors.clear_for_export(res.tab_id);
                    let base = print_ready_message(lang, &file_name(html_path));
                    let message = match &res.css_fallback {
                        Some(fallback) => {
                            format!("{base} {}", export_css_fallback_notice(lang, fallback))
                        }
                        None => base,
                    };
                    s.export_notice = Some(ExportNotice::print_ready(message, html_path.clone()));
                }
                ExportOutcome::Failed {
                    error,
                    fallback_html_path,
                } => {
                    if s.export_notice
                        .as_ref()
                        .is_some_and(|n| n.kind == ExportNoticeKind::InProgress)
                    {
                        s.export_notice = None;
                    }
                    s.push_error(AppError::export_document(
                        res.path.clone(),
                        error_format,
                        error.clone(),
                        fallback_html_path.clone(),
                        res.tab_id,
                    ));
                }
            };
            if target_window == self.loaded_window
                || self.other_windows.contains_key(&target_window)
            {
                self.with_window_slot(&target_window, apply_to);
            } else {
                apply_to(self);
            }
            if let Some((html_path, uri)) = open_print_target
                && let Err(err) = tx.open_url(&uri)
            {
                let push_launch_err = |s: &mut State| {
                    s.push_error(AppError::export_document(
                        html_path.clone(),
                        ExportFormat::Html,
                        ExportError::BrowserLaunch(err.to_string()),
                        Some(html_path.clone()),
                        res.tab_id,
                    ));
                };
                if target_window == self.loaded_window
                    || self.other_windows.contains_key(&target_window)
                {
                    self.with_window_slot(&target_window, push_launch_err);
                } else {
                    push_launch_err(self);
                }
            }
        }
        true
    }

    pub(crate) fn apply_completed_document_saves(&mut self, tx: &mut Tx) -> bool {
        let results = self.doc_save_worker.drain_completed();
        let mut changed = false;

        for res in results {
            changed = true;
            let _ = self.finish_save_job(res.tab_id);
            let tab_window = self.find_window_for_tab(res.tab_id);
            let save_err = match &res.outcome {
                DocumentSaveOutcome::Saved { .. } => None,
                DocumentSaveOutcome::Conflict { .. } if res.is_auto_save => {
                    Some(AppError::auto_save_conflict(res.path.clone(), res.tab_id))
                }
                DocumentSaveOutcome::Conflict { .. } => None,
                DocumentSaveOutcome::IoError(e) => {
                    Some(AppError::save_file(res.path.clone(), e, res.tab_id))
                }
            };
            let is_conflict =
                matches!(res.outcome, DocumentSaveOutcome::Conflict { .. }) && !res.is_auto_save;

            if let Some(win_key) = tab_window {
                let path = res.path.clone();
                let canonical_path = res.canonical_path.clone();
                let tab_id = res.tab_id;
                let edit_rev = res.edit_rev;
                let migrated_images = res.migrated_images.clone();
                if matches!(res.outcome, DocumentSaveOutcome::Saved { .. }) {
                    for m in &migrated_images {
                        self.image_loader
                            .rekey_local_entry(&m.old_path, &m.new_path);
                    }
                }
                let is_auto_save = res.is_auto_save;
                let outcome = res.outcome;
                let mut draft_to_delete: Option<String> = None;
                let mut conflict_snapshot: Option<(String, Arc<FingerprintSnapshot>)> = None;
                let saved_clean = self.with_window_slot(&win_key, |s| match outcome {
                    DocumentSaveOutcome::Saved {
                        fingerprint,
                        disk_metadata,
                    } => {
                        let mut clean_save = false;
                        let mut path_changed = false;
                        if let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id)
                            && let Some(doc) = s.tabs[tab_idx].as_document_mut()
                        {
                            path_changed = doc.path() != Some(path.as_path());
                            if !migrated_images.is_empty() {
                                let replacements: Vec<(String, String)> = migrated_images
                                    .iter()
                                    .map(|m| (m.old_url.clone(), m.new_url.clone()))
                                    .collect();
                                doc.rewrite_staged_image_urls(&replacements);
                            }
                            doc.saved_fingerprint = fingerprint;
                            doc.disk_metadata = disk_metadata;
                            doc.notice = None;
                            doc.dismissed_external_fingerprint = None;
                            doc.set_file_path(path.clone(), canonical_path.clone());
                            doc.auto_save_at = None;
                            doc.auto_save_in_flight_rev = None;
                            doc.auto_save_conflict_rev = None;
                            if doc.edit_rev == edit_rev {
                                doc.staged_assets_dirs.clear();
                                doc.saved_rev = Some(doc.edit_rev);
                                doc.cached_dirty = false;
                                doc.dirty_reconcile_pending = false;
                                doc.dirty_reconcile_at = None;
                                doc.dirty_reconcile_in_flight = None;
                                clean_save = true;
                                doc.recovery_snapshot_at = None;
                                doc.recovery_written_rev = None;
                                draft_to_delete = Some(doc.recovery_id.clone());
                            } else {
                                doc.saved_rev = None;
                                doc.cached_dirty = true;
                                doc.dirty_reconcile_pending = true;
                                doc.dirty_reconcile_at = None;
                                doc.dirty_reconcile_in_flight = None;
                            }
                        }
                        s.invalidate_link_rewrite_undo_for_path(&path, canonical_path.as_deref());
                        if s.save_conflict.as_ref().is_some_and(|c| c.tab_id == tab_id) {
                            s.save_conflict = None;
                            s.clear_overlay_focus(OverlayKind::SaveConflict);
                        }
                        let active_id = s.tabs[s.active].id;
                        let mut i = 0usize;
                        while i < s.tabs.len() {
                            let duplicate = s.tabs[i].id != tab_id
                                && s.tabs[i].as_document().is_some_and(|d| {
                                    d.path().is_some_and(|p| {
                                        crate::windows::cached_paths_match(
                                            p,
                                            d.canonical_path(),
                                            path.as_path(),
                                            canonical_path.as_deref(),
                                        )
                                    })
                                });
                            if duplicate {
                                let is_dirty =
                                    s.tabs[i].as_document().is_some_and(OpenDocument::is_dirty);
                                if is_dirty {
                                    if let Some(doc) = s.tabs[i].as_document_mut() {
                                        doc.detach_as_untitled_duplicate(path.clone());
                                    }
                                    i += 1;
                                } else {
                                    let removed = s.tabs.remove(i);
                                    s.clear_tab_io_activity(removed.id);
                                }
                            } else {
                                i += 1;
                            }
                        }
                        for slot in s.other_windows.values_mut() {
                            for tab in &mut slot.tabs {
                                if tab.id == tab_id {
                                    continue;
                                }
                                if let Some(doc) = tab.as_document_mut()
                                    && doc.path().is_some_and(|p| {
                                        crate::windows::cached_paths_match(
                                            p,
                                            doc.canonical_path(),
                                            path.as_path(),
                                            canonical_path.as_deref(),
                                        )
                                    })
                                    && doc.is_dirty()
                                {
                                    doc.detach_as_untitled_duplicate(path.clone());
                                }
                            }
                        }
                        s.active = s
                            .tabs
                            .iter()
                            .position(|t| t.id == active_id)
                            .or_else(|| s.tabs.iter().position(|t| t.id == tab_id))
                            .unwrap_or(0);
                        record_recent(&mut s.recent, path.clone());
                        s.sync_auto_folder_root();
                        if !is_auto_save || path_changed {
                            s.refresh_folder_tree();
                        }
                        s.refresh_link_index_for_file(&path);
                        s.reconcile_file_watcher();
                        s.persist_config();
                        s.errors.clear_for_tab_save(tab_id);
                        clean_save
                    }
                    DocumentSaveOutcome::Conflict {
                        disk_fingerprint,
                        disk_metadata,
                        diff,
                    } => {
                        if let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id)
                            && let Some(doc) = s.tabs[tab_idx].as_document_mut()
                        {
                            doc.auto_save_in_flight_rev = None;
                            doc.auto_save_at = None;
                            doc.auto_save_conflict_rev = Some(doc.edit_rev);
                            if is_auto_save {
                                doc.recovery_written_rev = Some(doc.edit_rev);
                                doc.recovery_snapshot_at = None;
                                conflict_snapshot =
                                    Some((doc.recovery_id.clone(), doc.fingerprint_snapshot()));
                                if let Some(disk_fp) = disk_fingerprint
                                    && doc.dismissed_external_fingerprint != Some(disk_fp)
                                {
                                    doc.notice = Some(DocumentNotice::ExternalChange {
                                        disk_fingerprint: disk_fp,
                                        disk_metadata,
                                    });
                                }
                            } else if let Some(disk_fp) = disk_fingerprint {
                                doc.dismissed_external_fingerprint = None;
                                doc.notice = Some(DocumentNotice::ExternalChange {
                                    disk_fingerprint: disk_fp,
                                    disk_metadata,
                                });
                            }
                        }
                        if is_auto_save {
                            if let Some(err) = save_err.clone() {
                                s.push_error(err);
                            }
                        } else if s.save_conflict.is_none() {
                            if !s.has_overlay_focus(OverlayKind::SaveConflict) {
                                s.capture_overlay_focus(OverlayKind::SaveConflict, tx);
                            }
                            let precomputed = diff.unwrap_or_else(|| SaveConflictDiff {
                                fallback: Some(SaveConflictDiffFallback::Unreadable),
                                ..SaveConflictDiff::default()
                            });
                            s.open_save_conflict(SaveConflictDialogState::with_diff(
                                tab_id,
                                path.clone(),
                                precomputed,
                            ));
                        }
                        false
                    }
                    DocumentSaveOutcome::IoError(_) => {
                        if let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id)
                            && let Some(doc) = s.tabs[tab_idx].as_document_mut()
                        {
                            doc.auto_save_in_flight_rev = None;
                            if is_auto_save {
                                doc.auto_save_at = None;
                            }
                        }
                        if let Some(err) = save_err.clone() {
                            s.push_error(err);
                        }
                        false
                    }
                });
                if saved_clean {
                    self.io_activity.saved_badge_by_tab.insert(
                        tab_id,
                        SavedBadgeState {
                            edit_rev,
                            clear_at: None,
                        },
                    );
                    tx.wake_after(Duration::ZERO);
                } else {
                    self.io_activity.saved_badge_by_tab.remove(&tab_id);
                }
                if let Some(draft_id) = draft_to_delete {
                    self.delete_recovery_draft_by_id(&draft_id);
                    self.mark_session_manifest_dirty();
                }
                if let Some((draft_id, snapshot)) = conflict_snapshot {
                    self.write_recovery_draft_now(&draft_id, snapshot);
                    self.mark_session_manifest_dirty();
                }
            } else {
                self.io_activity.saved_badge_by_tab.remove(&res.tab_id);
                if let Some(err) = &save_err {
                    self.push_error(err.clone());
                }
            }

            if is_conflict {
                if let Some(pending) = self.pending_after_save.as_mut()
                    && pending.waiting_saves.remove(&res.tab_id).is_some()
                {
                    pending.paused_for_conflict = true;
                }
                for slot in self.other_windows.values_mut() {
                    if let Some(pending) = slot.pending_after_save.as_mut()
                        && pending.waiting_saves.remove(&res.tab_id).is_some()
                    {
                        pending.paused_for_conflict = true;
                    }
                }
            } else if let Some(err) = save_err {
                if self
                    .pending_after_save
                    .as_ref()
                    .is_some_and(|p| p.waiting_saves.contains_key(&res.tab_id))
                {
                    self.pending_after_save = None;
                    self.push_error(err.clone());
                }
                for slot in self.other_windows.values_mut() {
                    if slot
                        .pending_after_save
                        .as_ref()
                        .is_some_and(|p| p.waiting_saves.contains_key(&res.tab_id))
                    {
                        slot.pending_after_save = None;
                        slot.errors.push(err.clone());
                    }
                }
            } else {
                if let Some(pending) = self.pending_after_save.as_mut()
                    && pending
                        .waiting_saves
                        .get(&res.tab_id)
                        .is_some_and(|&min_job_id| res.job_id >= min_job_id)
                {
                    pending.waiting_saves.remove(&res.tab_id);
                }
                for slot in self.other_windows.values_mut() {
                    if let Some(pending) = slot.pending_after_save.as_mut()
                        && pending
                            .waiting_saves
                            .get(&res.tab_id)
                            .is_some_and(|&min_job_id| res.job_id >= min_job_id)
                    {
                        pending.waiting_saves.remove(&res.tab_id);
                    }
                }
            }
        }

        if self
            .pending_after_save
            .as_ref()
            .is_some_and(PendingAfterSave::is_ready_to_advance)
            && let Some(pending) = self.pending_after_save.take()
        {
            continue_pending_save_and_close(self, pending.action, tx);
            changed = true;
        }

        let ready_other_keys: Vec<String> = self
            .other_windows
            .iter()
            .filter_map(|(k, slot)| {
                let pending = slot.pending_after_save.as_ref()?;
                if pending.is_ready_to_advance()
                    && !matches!(pending.action, UnsavedConfirmAction::CloseWindow)
                {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        for key in ready_other_keys {
            self.with_window_slot(&key, |s| {
                if let Some(pending) = s.pending_after_save.take() {
                    continue_pending_save_and_close(s, pending.action, tx);
                }
            });
            changed = true;
        }

        changed
    }

    pub(crate) fn paste_into_preview_selection(
        &mut self,
        content: &rune::ClipboardContent,
        tx: &mut Tx,
    ) -> bool {
        let tab_id = self.active_tab().id;
        let doc_path = self
            .active_document()
            .and_then(|d| d.path().map(ToOwned::to_owned));
        let outcome = {
            let Some(doc) = self.active_document_mut() else {
                return false;
            };
            if doc.mode != DocumentMode::Preview || doc.selection.is_none() {
                return false;
            }
            doc.replace_selection_with_clipboard(content, doc_path.as_deref(), tx)
        };
        match outcome {
            crate::document::PreviewPasteOutcome::NotHandled => false,
            crate::document::PreviewPasteOutcome::Applied => {
                self.errors.clear_for_clipboard_image(tab_id);
                true
            }
            crate::document::PreviewPasteOutcome::DeferredImageSave {
                target,
                insert_offset,
                doc_path,
                image,
            } => {
                self.enqueue_pasted_image_save(
                    PendingImageSave {
                        tab_id,
                        target,
                        insert_offset,
                        doc_path,
                        image,
                    },
                    tx,
                );
                true
            }
        }
    }

    pub(crate) fn enqueue_pasted_image_save(&mut self, req: PendingImageSave, tx: &mut Tx) {
        self.start_image_save_job(req.tab_id);
        let wake_handle = self.primary_handle.clone();
        let staged_dir = if req.doc_path.is_none() {
            self.find_tab_any_window(req.tab_id)
                .and_then(Tab::as_document)
                .and_then(|doc| doc.staged_assets_dirs.first().cloned())
        } else {
            None
        };
        self.image_save_worker.enqueue(ImageSaveJob {
            tab_id: req.tab_id,
            doc_path: req.doc_path,
            workspace_root: self.folder_tree.root.clone(),
            attachments: self.attachments.clone(),
            staged_dir,
            payload: ImageSavePayload::ClipboardPng {
                target: req.target,
                insert_offset: req.insert_offset,
                image: req.image,
            },
            wake_handle,
        });
        if self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
    }

    pub(crate) fn enqueue_dropped_image_copies(&mut self, images: Vec<PathBuf>, tx: &mut Tx) {
        if images.is_empty() {
            return;
        }
        let Some(doc) = self.active_document() else {
            return;
        };
        let tab_id = self.active_tab().id;
        let doc_path = doc.path().map(ToOwned::to_owned);
        let staged_dir = if doc_path.is_none() {
            doc.staged_assets_dirs.first().cloned()
        } else {
            None
        };
        self.start_image_save_job(tab_id);
        let wake_handle = self.primary_handle.clone();
        self.image_save_worker.enqueue(ImageSaveJob {
            tab_id,
            doc_path,
            workspace_root: self.folder_tree.root.clone(),
            attachments: self.attachments.clone(),
            staged_dir,
            payload: ImageSavePayload::DroppedImages { images },
            wake_handle,
        });
        if self.primary_handle.is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
    }

    fn find_document_by_tab_id_mut(&mut self, tab_id: u64) -> Option<&mut OpenDocument> {
        if let Some(doc) = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .and_then(Tab::as_document_mut)
        {
            return Some(doc);
        }
        for slot in self.other_windows.values_mut() {
            if let Some(doc) = slot
                .tabs
                .iter_mut()
                .find(|t| t.id == tab_id)
                .and_then(Tab::as_document_mut)
            {
                return Some(doc);
            }
        }
        None
    }

    fn discard_orphaned_image_save(&mut self, saved_path: &Path, tab_id: u64) {
        if let Err(err) = std::fs::remove_file(saved_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            let _ = err;
        }
        self.push_error(AppError::PasteImageTargetGone { tab_id });
    }

    pub(crate) fn apply_completed_image_saves(&mut self) -> bool {
        let results = self.image_save_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        for res in results {
            if self.finish_image_save_job(res.tab_id) {
                changed = true;
            }
            match res.payload {
                ImageSaveResultPayload::ClipboardPng {
                    target,
                    insert_offset,
                    outcome,
                } => match outcome {
                    Ok(saved_path) => {
                        let md = crate::format::markdown_image_for_path(
                            &saved_path,
                            res.doc_path.as_deref(),
                        );
                        let alt = saved_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("image")
                            .to_owned();
                        let url = if let Some(doc_path) = res.doc_path.as_deref() {
                            crate::format::markdown_image_for_path(&saved_path, Some(doc_path))
                                .strip_prefix(&format!("![{alt}]("))
                                .and_then(|rest| rest.strip_suffix(')'))
                                .map(|u| crate::image_loader::strip_angle_brackets(u).to_owned())
                                .unwrap_or_else(|| saved_path.to_string_lossy().replace('\\', "/"))
                        } else {
                            saved_path.to_string_lossy().replace('\\', "/")
                        };
                        let outline_visible =
                            self.sidebar_open && self.sidebar_mode == SidebarMode::Outline;
                        let Some(doc) = self.find_document_by_tab_id_mut(res.tab_id) else {
                            self.discard_orphaned_image_save(&saved_path, res.tab_id);
                            changed = true;
                            continue;
                        };
                        if let Some(dir) = res.staged_dir {
                            doc.record_staged_assets_dir(dir);
                        }
                        match target {
                            ImageSaveTarget::TableCell {
                                block_id,
                                cell: (r, c),
                            } => {
                                let cell_exists =
                                    crate::table::find_table_mut(&mut doc.blocks, block_id)
                                        .and_then(|table| table.cell(r, c))
                                        .is_some();
                                if !cell_exists {
                                    self.discard_orphaned_image_save(&saved_path, res.tab_id);
                                    changed = true;
                                    continue;
                                }
                                doc.ensure_edit_snapshot(block_id, Some((r, c)));
                                if let Some(table) =
                                    crate::table::find_table_mut(&mut doc.blocks, block_id)
                                {
                                    if let Some(edit) = table.cell_mut(r, c) {
                                        let clamped = edit.text.floor_char_boundary(insert_offset);
                                        edit.set_caret(clamped);
                                        edit.insert(&md);
                                    }
                                    table.mark_cell_dirty(r, c);
                                }
                                doc.bump_block_rev(block_id);
                                doc.refresh_single_block_metadata(block_id);
                                doc.mark_block_modified(block_id);
                                doc.commit_edit_snapshot(block_id, Some((r, c)), false);
                                self.errors.clear_for_clipboard_image(res.tab_id);
                                changed = true;
                            }
                            ImageSaveTarget::RichBlock { block_id } => {
                                if find_rich_block_mut(&mut doc.blocks, block_id).is_none() {
                                    self.discard_orphaned_image_save(&saved_path, res.tab_id);
                                    changed = true;
                                    continue;
                                }
                                let is_empty_paragraph =
                                    find_rich_block_mut(&mut doc.blocks, block_id).is_some_and(
                                        |(_, kind, edit)| {
                                            *kind == crate::rich_md::RichBlockKind::Paragraph
                                                && edit.text.trim().is_empty()
                                        },
                                    );
                                if is_empty_paragraph {
                                    if let Some(idx) = doc.blocks.position_by_id(block_id) {
                                        let tok = doc.begin_splice_history(idx, idx + 1);
                                        doc.blocks.replace_block(
                                            idx,
                                            crate::rich_md::EditorBlock::Image {
                                                id: block_id,
                                                alt,
                                                url,
                                                title: None,
                                            },
                                        );
                                        doc.focused_block = None;
                                        doc.bump_block_rev(block_id);
                                        doc.refresh_block_metadata();
                                        doc.mark_block_modified(block_id);
                                        doc.finish_splice_history(tok, idx + 1);
                                        self.errors.clear_for_clipboard_image(res.tab_id);
                                        changed = true;
                                    }
                                } else {
                                    doc.ensure_edit_snapshot(block_id, None);
                                    let mut full_refresh = false;
                                    if let Some((_, kind, edit)) =
                                        find_rich_block_mut(&mut doc.blocks, block_id)
                                    {
                                        let clamped = edit.text.floor_char_boundary(insert_offset);
                                        edit.set_caret(clamped);
                                        edit.insert(&md);
                                        let prev_kind = *kind;
                                        crate::rich_md::apply_block_input_rule(kind, edit);
                                        full_refresh = *kind != prev_kind;
                                    }
                                    doc.bump_block_rev(block_id);
                                    if full_refresh {
                                        doc.refresh_block_metadata();
                                    } else {
                                        doc.refresh_single_block_metadata(block_id);
                                    }
                                    doc.mark_block_modified(block_id);
                                    doc.commit_edit_snapshot(block_id, None, false);
                                    self.errors.clear_for_clipboard_image(res.tab_id);
                                    changed = true;
                                }
                            }
                            ImageSaveTarget::FootnoteDef { block_id } => {
                                let footnote_exists = matches!(
                                    doc.blocks.materialize_by_id_mut(block_id),
                                    Some(crate::rich_md::EditorBlock::FootnoteDef { .. })
                                );
                                if !footnote_exists {
                                    self.discard_orphaned_image_save(&saved_path, res.tab_id);
                                    changed = true;
                                    continue;
                                }
                                doc.ensure_edit_snapshot(block_id, None);
                                if let Some(crate::rich_md::EditorBlock::FootnoteDef {
                                    edit, ..
                                }) = doc.blocks.materialize_by_id_mut(block_id)
                                {
                                    let clamped = edit.text.floor_char_boundary(insert_offset);
                                    edit.set_caret(clamped);
                                    edit.insert(&md);
                                }
                                doc.bump_block_rev(block_id);
                                doc.refresh_single_block_metadata(block_id);
                                doc.mark_block_modified(block_id);
                                doc.commit_edit_snapshot(block_id, None, false);
                                self.errors.clear_for_clipboard_image(res.tab_id);
                                changed = true;
                            }
                            ImageSaveTarget::Source => {
                                if doc.mode != DocumentMode::Source {
                                    self.discard_orphaned_image_save(&saved_path, res.tab_id);
                                    changed = true;
                                    continue;
                                }
                                doc.ensure_source_snapshot();
                                let clamped = doc.edit.text.floor_char_boundary(insert_offset);
                                doc.edit.set_caret(clamped);
                                doc.edit.insert(&md);
                                doc.commit_source_snapshot_with_coalesce(false);
                                doc.flush_source_metadata(outline_visible);
                                self.errors.clear_for_clipboard_image(res.tab_id);
                                changed = true;
                            }
                        }
                    }
                    Err(err) => {
                        self.push_error(AppError::save_clipboard_image(
                            res.doc_path.unwrap_or_default(),
                            &err,
                            res.tab_id,
                        ));
                        changed = true;
                    }
                },
                ImageSaveResultPayload::DroppedImages { copied } => {
                    let Some(doc) = self.find_document_by_tab_id_mut(res.tab_id) else {
                        for item in &copied {
                            if item.newly_copied
                                && let Err(err) = std::fs::remove_file(&item.resolved_path)
                                && err.kind() != std::io::ErrorKind::NotFound
                            {
                                let _ = err;
                            }
                        }
                        changed = true;
                        continue;
                    };
                    let has_staged_dir = res.staged_dir.is_some();
                    if let Some(dir) = res.staged_dir {
                        doc.record_staged_assets_dir(dir);
                    }
                    let link_doc_path = if has_staged_dir {
                        None
                    } else {
                        doc.path().or(res.doc_path.as_deref())
                    };
                    let md = copied
                        .iter()
                        .map(|item| {
                            crate::format::markdown_image_for_path(
                                &item.resolved_path,
                                link_doc_path,
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    crate::ui::insert_dropped_markdown_into_document(doc, md);
                    changed = true;
                }
            }
        }
        changed
    }

    pub(crate) fn apply_completed_image_loads(&mut self) -> bool {
        let updated = self.image_loader.apply_completed();
        if updated.is_empty() {
            return false;
        }
        let completed: std::collections::HashSet<crate::image_loader::ImageSourceKey> =
            updated.into_iter().collect();
        let prose_w = 760.0f32;
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                doc.update_image_block_heights(&self.image_loader, &completed, prose_w);
            }
        }
        for slot in self.other_windows.values_mut() {
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    doc.update_image_block_heights(&self.image_loader, &completed, prose_w);
                }
            }
        }
        true
    }

    pub(crate) fn apply_completed_mermaid_renders(&mut self) -> bool {
        !self.mermaid_worker.apply_completed().is_empty()
    }

    pub(crate) fn apply_completed_dirty_reconciles(&mut self) -> bool {
        let results = self.dirty_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        for res in results {
            if let Some(doc) = self
                .tabs
                .iter_mut()
                .find(|t| t.id == res.tab_id)
                .and_then(Tab::as_document_mut)
            {
                if doc.apply_dirty_fingerprint(res.edit_rev, res.generation, res.fingerprint) {
                    changed = true;
                }
                continue;
            }
            for slot in self.other_windows.values_mut() {
                if let Some(doc) = slot
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == res.tab_id)
                    .and_then(Tab::as_document_mut)
                {
                    if doc.apply_dirty_fingerprint(res.edit_rev, res.generation, res.fingerprint) {
                        changed = true;
                    }
                    break;
                }
            }
        }
        changed
    }

    pub(crate) fn poll_mermaid_preview_debounces(&mut self, now: f64) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                changed |= doc.poll_mermaid_preview_debounce(now);
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    changed |= doc.poll_mermaid_preview_debounce(now);
                }
            }
        }
        changed
    }

    pub(crate) fn poll_math_preview_debounces(&mut self, now: f64) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                changed |= doc.poll_math_preview_debounce(now);
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    changed |= doc.poll_math_preview_debounce(now);
                }
            }
        }
        changed
    }

    pub(crate) fn apply_completed_split_previews(&mut self) -> bool {
        let results = self.split_preview_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        for res in results {
            if let Some(doc) = self
                .tabs
                .iter_mut()
                .find(|t| t.id == res.tab_id)
                .and_then(Tab::as_document_mut)
            {
                if doc.apply_split_preview_result(res.edit_rev, res.generation, res.parsed) {
                    changed = true;
                }
                continue;
            }
            for slot in self.other_windows.values_mut() {
                if let Some(doc) = slot
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == res.tab_id)
                    .and_then(Tab::as_document_mut)
                {
                    if doc.apply_split_preview_result(res.edit_rev, res.generation, res.parsed) {
                        changed = true;
                    }
                    break;
                }
            }
        }
        changed
    }

    pub(crate) fn poll_split_preview_debounces(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = self.apply_completed_split_previews();
        let wake_handle = self.primary_handle.clone();
        let mut to_enqueue: Vec<SplitPreviewJob> = Vec::new();
        let primary_active_id = self.tabs.get(self.active).map(|t| t.id);
        let primary_secondary_id = self.secondary_tab_id;
        for tab in &mut self.tabs {
            let is_visible = Some(tab.id) == primary_active_id
                || primary_secondary_id.is_some_and(|sec_id| sec_id == tab.id);
            if !is_visible {
                continue;
            }
            let tab_id = tab.id;
            if let Some(doc) = tab.as_document_mut()
                && let Some((edit_rev, generation, source)) =
                    doc.take_due_split_preview_job(now, Some(tx))
            {
                to_enqueue.push(SplitPreviewJob {
                    tab_id,
                    edit_rev,
                    generation,
                    source,
                    wake_handle: wake_handle.clone(),
                });
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            let slot_active_id = slot.tabs.get(slot.active).map(|t| t.id);
            let slot_secondary_id = slot.secondary_tab_id;
            for tab in &mut slot.tabs {
                let is_visible = Some(tab.id) == slot_active_id
                    || slot_secondary_id.is_some_and(|sec_id| sec_id == tab.id);
                if !is_visible {
                    continue;
                }
                let tab_id = tab.id;
                if let Some(doc) = tab.as_document_mut()
                    && let Some((edit_rev, generation, source)) =
                        doc.take_due_split_preview_job(now, Some(tx))
                {
                    to_enqueue.push(SplitPreviewJob {
                        tab_id,
                        edit_rev,
                        generation,
                        source,
                        wake_handle: wake_handle.clone(),
                    });
                }
            }
        }
        let enqueued_any = !to_enqueue.is_empty();
        for job in to_enqueue {
            self.split_preview_worker.enqueue(job);
        }
        if enqueued_any && !self.split_preview_worker.has_worker() {
            changed |= self.apply_completed_split_previews();
        } else if self.primary_handle.is_none()
            && self.split_preview_worker.has_pending_or_in_flight()
        {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }

    pub(crate) fn poll_source_metadata_debounces(&mut self, now: f64) -> bool {
        let mut changed = false;
        let primary_outline_visible =
            self.sidebar_open && self.sidebar_mode == SidebarMode::Outline;
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut() {
                changed |= doc.poll_source_metadata_debounce(now, primary_outline_visible);
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            let slot_outline_visible =
                slot.sidebar_open && self.sidebar_mode == SidebarMode::Outline;
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    changed |= doc.poll_source_metadata_debounce(now, slot_outline_visible);
                }
            }
        }
        changed
    }

    pub(crate) fn poll_dirty_reconciles(&mut self, now: f64, tx: &mut Tx) -> bool {
        let changed = self.apply_completed_dirty_reconciles();
        let wake_handle = self.primary_handle.clone();
        let mut to_enqueue: Vec<DirtyReconcileJob> = Vec::new();
        for tab in &mut self.tabs {
            let tab_id = tab.id;
            let Some(doc) = tab.as_document_mut() else {
                continue;
            };
            if !doc.dirty_reconcile_pending {
                continue;
            }
            match doc.dirty_reconcile_at {
                None => {
                    let due = now + DIRTY_RECONCILE_DEBOUNCE_SECS;
                    doc.dirty_reconcile_at = Some(due);
                    tx.wake_at(due);
                }
                Some(due) if now >= due => {
                    let (edit_rev, generation, snapshot) = doc.prepare_async_dirty_reconcile();
                    to_enqueue.push(DirtyReconcileJob {
                        tab_id,
                        edit_rev,
                        generation,
                        snapshot,
                        wake_handle: wake_handle.clone(),
                    });
                }
                Some(_) => {}
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            for tab in &mut slot.tabs {
                let tab_id = tab.id;
                let Some(doc) = tab.as_document_mut() else {
                    continue;
                };
                if !doc.dirty_reconcile_pending {
                    continue;
                }
                match doc.dirty_reconcile_at {
                    None => {
                        let due = now + DIRTY_RECONCILE_DEBOUNCE_SECS;
                        doc.dirty_reconcile_at = Some(due);
                        tx.wake_at(due);
                    }
                    Some(due) if now >= due => {
                        let (edit_rev, generation, snapshot) = doc.prepare_async_dirty_reconcile();
                        to_enqueue.push(DirtyReconcileJob {
                            tab_id,
                            edit_rev,
                            generation,
                            snapshot,
                            wake_handle: wake_handle.clone(),
                        });
                    }
                    Some(_) => {}
                }
            }
        }
        for job in to_enqueue {
            self.dirty_worker.enqueue(job);
        }
        if self.primary_handle.is_none() && self.dirty_worker.has_pending_or_in_flight() {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }

    pub(crate) fn mark_session_manifest_dirty(&mut self) {
        if self.config_path.is_some() {
            self.session_manifest_dirty = true;
        }
    }

    pub(crate) fn delete_recovery_draft_by_id(&mut self, draft_id: &str) {
        let Some(cfg_path) = self.config_path.as_deref() else {
            return;
        };
        let path = session::recovery_draft_path(cfg_path, draft_id);
        self.session_worker
            .enqueue(SessionRecoveryJob::DeleteDraft { path });
    }

    fn write_recovery_draft_now(&mut self, draft_id: &str, snapshot: Arc<FingerprintSnapshot>) {
        let Some(cfg_path) = self.config_path.as_deref() else {
            return;
        };
        let path = session::recovery_draft_path(cfg_path, draft_id);
        self.session_worker
            .enqueue(SessionRecoveryJob::WriteDraft { path, snapshot });
    }

    pub(crate) fn snapshot_session_manifest(&self, clean_shutdown: bool) -> SessionManifest {
        let mut windows = Vec::new();
        for key in self.open_window_keys_ordered() {
            let Some((tabs, active, secondary_tab_id, doc_split_ratio, sidebar_open, folder_tree)) =
                (if key == self.loaded_window {
                    Some((
                        &self.tabs,
                        self.active,
                        self.secondary_tab_id,
                        self.doc_split_ratio,
                        self.sidebar_open,
                        &self.folder_tree,
                    ))
                } else {
                    self.other_windows.get(&key).map(|slot| {
                        (
                            &slot.tabs,
                            slot.active,
                            slot.secondary_tab_id,
                            slot.doc_split_ratio,
                            slot.sidebar_open,
                            &slot.folder_tree,
                        )
                    })
                })
            else {
                continue;
            };
            let pinned_folder_root = if folder_tree.pinned {
                folder_tree.root.clone()
            } else {
                None
            };
            let persisted_tabs: Vec<PersistedTab> = tabs
                .iter()
                .map(|tab| match tab.as_document() {
                    None => PersistedTab {
                        kind: PersistedTabKind::Empty,
                        mode: PersistedDocumentMode::Preview,
                        recovery_id: None,
                        base_fingerprint: None,
                    },
                    Some(doc) => {
                        let dirty = doc.is_dirty();
                        let recovery_id = if dirty && !clean_shutdown {
                            Some(doc.recovery_id.clone())
                        } else {
                            None
                        };
                        let base_fingerprint = if dirty && !clean_shutdown {
                            Some(PersistedFingerprint::from(doc.saved_fingerprint))
                        } else {
                            None
                        };
                        let kind = match &doc.origin {
                            DocumentOrigin::Untitled => PersistedTabKind::Untitled,
                            DocumentOrigin::File(path) => {
                                PersistedTabKind::File { path: path.clone() }
                            }
                        };
                        PersistedTab {
                            kind,
                            mode: PersistedDocumentMode::from(doc.mode),
                            recovery_id,
                            base_fingerprint,
                        }
                    }
                })
                .collect();
            let active = if persisted_tabs.is_empty() {
                0
            } else {
                active.min(persisted_tabs.len() - 1)
            };
            let secondary_tab_index = secondary_tab_id
                .and_then(|sec_id| tabs.iter().position(|t| t.id == sec_id))
                .filter(|&idx| idx != active && idx < persisted_tabs.len());
            let doc_split_ratio =
                secondary_tab_index.map(|_| settings::sanitize_split_ratio(doc_split_ratio));
            windows.push(PersistedWindow {
                key,
                active,
                tabs: persisted_tabs,
                sidebar_open,
                pinned_folder_root,
                secondary_tab_index,
                doc_split_ratio,
            });
        }
        SessionManifest {
            version: SESSION_MANIFEST_VERSION,
            clean_shutdown,
            windows,
        }
    }

    pub(crate) fn capture_last_closed_session(&mut self) {
        if self.config_path.is_none() {
            return;
        }
        self.last_closed_session = Some(self.snapshot_session_manifest(true));
    }

    pub(crate) fn persist_session_manifest(&mut self, clean_shutdown: bool) {
        if self.startup_restore.is_some() {
            return;
        }
        let Some(cfg_path) = self.config_path.as_deref() else {
            return;
        };
        let manifest = self.snapshot_session_manifest(clean_shutdown);
        if self.last_persisted_session.as_ref() == Some(&manifest) {
            return;
        }
        self.last_persisted_session = Some(manifest.clone());
        let path = session::session_manifest_path(cfg_path);
        self.session_worker
            .enqueue(SessionRecoveryJob::WriteManifest { path, manifest });
    }

    pub(crate) fn flush_clean_shutdown_session_sync(&mut self) {
        let mut dummy_tx = Tx::default();
        self.apply_completed_document_saves(&mut dummy_tx);
        if self.startup_restore.is_some() {
            self.session_worker.flush();
            return;
        }
        let Some(cfg_path) = self.config_path.clone() else {
            return;
        };
        let manifest = if self.open_window_count() == 0 {
            self.last_closed_session
                .take()
                .unwrap_or_else(|| self.snapshot_session_manifest(true))
        } else {
            self.snapshot_session_manifest(true)
        };
        let recovery_dir = session::recovery_dir_path(&cfg_path);
        self.session_worker
            .enqueue(SessionRecoveryJob::PruneRecoveryDir {
                dir: recovery_dir,
                keep_file_names: HashSet::new(),
            });
        let manifest_path = session::session_manifest_path(&cfg_path);
        self.last_persisted_session = Some(manifest.clone());
        self.session_worker
            .enqueue(SessionRecoveryJob::WriteManifest {
                path: manifest_path,
                manifest,
            });
        self.session_worker.flush();
    }

    pub(crate) fn poll_auto_save_and_recovery(&mut self, now: f64, tx: &mut Tx) -> bool {
        let auto_save_enabled = self.auto_save_enabled;
        let auto_save_interval =
            settings::sanitize_auto_save_interval_secs(self.auto_save_interval_secs) as f64;
        let has_config_path = self.config_path.is_some();
        let wake_handle = self.primary_handle.clone();
        let workspace_root = self.folder_tree.root.clone();
        let attachments = self.attachments.clone();

        let mut auto_save_jobs: Vec<DocumentSaveJob> = Vec::new();
        let mut drafts_to_write: Vec<(String, Arc<FingerprintSnapshot>)> = Vec::new();
        let mut drafts_to_delete: Vec<String> = Vec::new();
        let mut manifest_changed = false;

        let mut inspect_tab = |tab: &mut Tab| {
            let tab_id = tab.id;
            let Some(doc) = tab.as_document_mut() else {
                return;
            };
            if !doc.is_dirty() {
                doc.auto_save_at = None;
                doc.recovery_snapshot_at = None;
                if doc.recovery_written_rev.take().is_some() {
                    drafts_to_delete.push(doc.recovery_id.clone());
                    manifest_changed = true;
                }
                return;
            }

            if auto_save_enabled
                && let DocumentOrigin::File(path) = &doc.origin
                && doc.auto_save_in_flight_rev != Some(doc.edit_rev)
                && doc.auto_save_conflict_rev != Some(doc.edit_rev)
            {
                match doc.auto_save_at {
                    None => {
                        let due = now + auto_save_interval;
                        doc.auto_save_at = Some(due);
                        tx.wake_at(due);
                    }
                    Some(due) if now >= due => {
                        doc.auto_save_at = None;
                        doc.auto_save_in_flight_rev = Some(doc.edit_rev);
                        auto_save_jobs.push(DocumentSaveJob {
                            job_id: 0,
                            tab_id,
                            edit_rev: doc.edit_rev,
                            path: path.clone(),
                            snapshot: doc.fingerprint_snapshot(),
                            staged_dirs: doc.staged_assets_dirs.clone(),
                            workspace_root: workspace_root.clone(),
                            attachments: attachments.clone(),
                            expected_disk_fingerprint: Some(doc.saved_fingerprint),
                            expected_disk_metadata: doc.disk_metadata,
                            force_overwrite: false,
                            is_auto_save: true,
                            wake_handle: wake_handle.clone(),
                        });
                    }
                    Some(due) => {
                        tx.wake_at(due);
                    }
                }
            } else {
                doc.auto_save_at = None;
            }

            if has_config_path && doc.recovery_written_rev != Some(doc.edit_rev) {
                match doc.recovery_snapshot_at {
                    None => {
                        let due = now + RECOVERY_SNAPSHOT_DEBOUNCE_SECS;
                        doc.recovery_snapshot_at = Some(due);
                        tx.wake_at(due);
                    }
                    Some(due) if now >= due => {
                        doc.recovery_snapshot_at = None;
                        doc.recovery_written_rev = Some(doc.edit_rev);
                        drafts_to_write.push((doc.recovery_id.clone(), doc.fingerprint_snapshot()));
                        manifest_changed = true;
                    }
                    Some(due) => {
                        tx.wake_at(due);
                    }
                }
            }
        };

        if self.is_window_open(&self.loaded_window) {
            for tab in &mut self.tabs {
                inspect_tab(tab);
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            for tab in &mut slot.tabs {
                inspect_tab(tab);
            }
        }

        let enqueued_auto_save = !auto_save_jobs.is_empty();
        for job in auto_save_jobs {
            let tab_id = job.tab_id;
            let (_job_id, coalesced) = self.doc_save_worker.enqueue(job);
            if !coalesced {
                self.start_save_job(tab_id);
            } else {
                self.io_activity.saved_badge_by_tab.remove(&tab_id);
            }
        }
        for (draft_id, snapshot) in drafts_to_write {
            self.write_recovery_draft_now(&draft_id, snapshot);
        }
        for draft_id in drafts_to_delete {
            self.delete_recovery_draft_by_id(&draft_id);
        }
        if manifest_changed {
            self.mark_session_manifest_dirty();
        }

        if has_config_path && self.session_manifest_dirty && self.startup_restore.is_none() {
            match self.session_manifest_save_at {
                None => {
                    let due = now + SESSION_MANIFEST_DEBOUNCE_SECS;
                    self.session_manifest_save_at = Some(due);
                    tx.wake_at(due);
                }
                Some(due) if now >= due => {
                    self.session_manifest_dirty = false;
                    self.session_manifest_save_at = None;
                    self.persist_session_manifest(false);
                }
                Some(due) => {
                    tx.wake_at(due);
                }
            }
        }

        enqueued_auto_save
    }

    fn collect_open_dirty_recovery_file_names(&self, cfg_path: &Path, keep: &mut HashSet<String>) {
        let mut collect_tabs = |tabs: &[Tab]| {
            for tab in tabs {
                if let Some(doc) = tab.as_document()
                    && doc.is_dirty()
                {
                    let dpath = session::recovery_draft_path(cfg_path, &doc.recovery_id);
                    if let Some(fname) = dpath.file_name().and_then(|n| n.to_str()) {
                        keep.insert(fname.to_owned());
                    }
                }
            }
        };
        collect_tabs(&self.tabs);
        for (key, slot) in &self.other_windows {
            if self.is_window_open(key) {
                collect_tabs(&slot.tabs);
            }
        }
    }

    fn apply_restored_primary_sidebar(
        &mut self,
        sidebar_open: bool,
        pinned_folder_root: Option<PathBuf>,
    ) {
        self.with_window_slot(PRIMARY_WINDOW_KEY, |s| {
            s.sidebar_open = sidebar_open;
            if let Some(root) = pinned_folder_root {
                s.folder_tree.set_root(root.clone(), true);
                let ancestors = s.folder_tree.ancestor_canonicals_for(&root);
                s.enqueue_folder_scan_job(root, ancestors);
            } else if sidebar_open && s.sidebar_mode == SidebarMode::Files {
                s.sync_auto_folder_root();
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open_restored_secondary_window_with_key(
        &mut self,
        new_key: String,
        tabs: Vec<Tab>,
        active: usize,
        secondary_tab_id: Option<u64>,
        doc_split_ratio: Option<f32>,
        sidebar_open: bool,
        pinned_folder_root: Option<PathBuf>,
        tx: &mut Tx,
    ) {
        let size = self.window_size.unwrap_or(DEFAULT_WINDOW_SIZE);
        let has_pinned_root = pinned_folder_root.is_some();
        let title = tabs
            .get(active.min(tabs.len().saturating_sub(1)))
            .map(|tab| Self::window_title_for_tab(tab, self.appearance.language))
            .unwrap_or_else(|| "mdx".to_owned());
        let mut slot =
            WindowSlot::with_tabs_and_sidebar(tabs, active, sidebar_open, pinned_folder_root);
        if let Some(sec_id) = secondary_tab_id
            && slot
                .tabs
                .iter()
                .position(|t| t.id == sec_id)
                .is_some_and(|idx| idx != slot.active)
        {
            slot.secondary_tab_id = Some(sec_id);
        }
        if let Some(ratio) = doc_split_ratio {
            slot.doc_split_ratio = settings::sanitize_split_ratio(ratio);
        }
        self.other_windows.insert(new_key.clone(), slot);
        let spec = crate::windows::build_secondary_window_spec(new_key.clone(), title, size, None);
        let handle = tx.open_shared_window(spec);
        let focus_seq = self.next_focus_seq;
        self.next_focus_seq += 1;
        self.window_meta.insert(
            new_key.clone(),
            WindowMeta {
                open: true,
                handle: Some(handle),
                placement: None,
                tab_bar_rect: None,
                focus_seq,
            },
        );
        if has_pinned_root || (sidebar_open && self.sidebar_mode == SidebarMode::Files) {
            self.with_window_slot(&new_key, |s| {
                if let Some(root) = s.folder_tree.root.clone()
                    && s.folder_tree.pinned
                {
                    let ancestors = s.folder_tree.ancestor_canonicals_for(&root);
                    s.enqueue_folder_scan_job(root, ancestors);
                } else if s.sidebar_open && s.sidebar_mode == SidebarMode::Files {
                    s.sync_auto_folder_root();
                }
            });
        }
    }

    fn materialize_prepared_tab(
        &mut self,
        target_window_key: &str,
        prepared: PreparedRestoredTab,
    ) -> MaterializedRestoredTab {
        let Some(doc) = prepared.content else {
            let tab_id = self.alloc_tab_id();
            return MaterializedRestoredTab {
                new_tab: Some(Tab::empty(tab_id)),
                dedup_match: None,
                recovered: None,
                conflict: None,
            };
        };

        if let DocumentOrigin::File(ref path) = doc.origin
            && let Some((existing_win_key, existing_idx)) =
                self.find_open_file_cached_across_windows(path, doc.canonical_path())
        {
            let mut recovered = None;
            let mut conflict = None;
            let existing_tab_id = self.with_window_slot(&existing_win_key, |s| {
                let tab = &mut s.tabs[existing_idx];
                let tab_id = tab.id;
                if let Some(existing_doc) = tab.as_document_mut()
                    && !existing_doc.is_dirty()
                {
                    match prepared.recovery {
                        PreparedRecoveryInfo::None => {}
                        PreparedRecoveryInfo::Recovered {
                            draft_id,
                            is_untitled,
                        } => {
                            *existing_doc = *doc;
                            recovered = Some(RecoveredTabRef {
                                window_key: existing_win_key.clone(),
                                tab_id,
                                draft_id,
                                is_untitled,
                            });
                        }
                        PreparedRecoveryInfo::Conflict {
                            path,
                            draft_id,
                            recovered_contents,
                            disk_fingerprint,
                        } => {
                            existing_doc.recovery_id = draft_id.clone();
                            conflict = Some(RecoveryConflict {
                                window_key: existing_win_key.clone(),
                                tab_id,
                                path,
                                draft_id,
                                recovered_contents,
                                disk_fingerprint,
                            });
                        }
                    }
                }
                tab_id
            });
            return MaterializedRestoredTab {
                new_tab: None,
                dedup_match: Some((existing_win_key, existing_tab_id)),
                recovered,
                conflict,
            };
        }

        let tab_id = self.alloc_tab_id();
        let (recovered, conflict) = match prepared.recovery {
            PreparedRecoveryInfo::None => (None, None),
            PreparedRecoveryInfo::Recovered {
                draft_id,
                is_untitled,
            } => (
                Some(RecoveredTabRef {
                    window_key: target_window_key.to_owned(),
                    tab_id,
                    draft_id,
                    is_untitled,
                }),
                None,
            ),
            PreparedRecoveryInfo::Conflict {
                path,
                draft_id,
                recovered_contents,
                disk_fingerprint,
            } => (
                None,
                Some(RecoveryConflict {
                    window_key: target_window_key.to_owned(),
                    tab_id,
                    path,
                    draft_id,
                    recovered_contents,
                    disk_fingerprint,
                }),
            ),
        };
        MaterializedRestoredTab {
            new_tab: Some(Tab::document(tab_id, *doc)),
            dedup_match: None,
            recovered,
            conflict,
        }
    }

    pub(crate) fn apply_completed_startup_restore(&mut self, tx: &mut Tx) -> bool {
        let results = self.startup_restore_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut changed = false;
        for result in results {
            match result {
                StartupRestoreResult::Skipped { prune_recovery } => {
                    let Some(restore_state) = self.startup_restore.take() else {
                        continue;
                    };
                    if prune_recovery {
                        let mut keep_recovery_files = HashSet::new();
                        self.collect_open_dirty_recovery_file_names(
                            &restore_state.config_path,
                            &mut keep_recovery_files,
                        );
                        let recovery_dir = session::recovery_dir_path(&restore_state.config_path);
                        self.session_worker
                            .enqueue(SessionRecoveryJob::PruneRecoveryDir {
                                dir: recovery_dir,
                                keep_file_names: keep_recovery_files,
                            });
                    }
                    self.session_manifest_dirty = false;
                    self.session_manifest_save_at = None;
                    self.persist_session_manifest(false);
                    changed = true;
                }
                StartupRestoreResult::PrimaryActiveTab { orig_idx, tab } => {
                    if self.startup_restore.is_none() {
                        continue;
                    }
                    let MaterializedRestoredTab {
                        new_tab,
                        dedup_match,
                        recovered,
                        conflict,
                    } = self.materialize_prepared_tab(PRIMARY_WINDOW_KEY, tab);
                    if let Some(restore_state) = self.startup_restore.as_mut() {
                        if let Some(r) = recovered {
                            restore_state.primary_recovered_tabs.push((orig_idx, r));
                        }
                        if let Some(c) = conflict {
                            restore_state.primary_conflicts.push((orig_idx, c));
                        }
                    }
                    if let Some(tab) = new_tab {
                        let tab_id = tab.id;
                        self.with_window_slot(PRIMARY_WINDOW_KEY, |s| {
                            if s.tabs.len() == 1 && s.tabs[0].is_empty() {
                                s.tabs[0] = tab;
                                s.active = 0;
                                s.sync_active_document_text_scale();
                                s.sync_auto_folder_root();
                            } else {
                                let prev_active_id = s.tabs.get(s.active).map(|t| t.id);
                                s.tabs.insert(0, tab);
                                if let Some(id) = prev_active_id
                                    && let Some(pos) = s.tabs.iter().position(|t| t.id == id)
                                {
                                    s.active = pos;
                                }
                            }
                        });
                        if let Some(restore_state) = self.startup_restore.as_mut() {
                            restore_state.primary_active_tab_id = Some(tab_id);
                            restore_state.primary_active_orig_idx = Some(orig_idx);
                        }
                    } else if let Some((existing_win_key, existing_tab_id)) = dedup_match
                        && existing_win_key == PRIMARY_WINDOW_KEY
                        && let Some(restore_state) = self.startup_restore.as_mut()
                    {
                        restore_state.primary_active_tab_id = Some(existing_tab_id);
                        restore_state.primary_active_orig_idx = Some(orig_idx);
                    }
                    changed = true;
                }
                StartupRestoreResult::Finished {
                    primary_active_emitted,
                    mut primary_restored_active,
                    mut primary_secondary_orig_idx,
                    mut primary_doc_split_ratio,
                    mut primary_remaining,
                    mut primary_sidebar_open,
                    mut primary_pinned_folder_root,
                    mut secondary_windows,
                    mut keep_recovery_files,
                } => {
                    let Some(mut restore_state) = self.startup_restore.take() else {
                        continue;
                    };

                    if !primary_active_emitted
                        && primary_remaining.is_empty()
                        && !secondary_windows.is_empty()
                    {
                        let promoted = secondary_windows.remove(0);
                        primary_remaining = promoted.tabs;
                        primary_restored_active = promoted.active_idx;
                        primary_secondary_orig_idx = promoted.secondary_orig_idx;
                        primary_doc_split_ratio = promoted.doc_split_ratio;
                        primary_sidebar_open = promoted.sidebar_open;
                        primary_pinned_folder_root = promoted.pinned_folder_root;
                    }

                    let primary_has_restored_window =
                        primary_active_emitted || !primary_remaining.is_empty();
                    let mut primary_restored_secondary_tab_id: Option<u64> = None;

                    if let (Some(anchor_tab_id), Some(anchor_orig_idx)) = (
                        restore_state.primary_active_tab_id,
                        restore_state.primary_active_orig_idx,
                    ) {
                        let mut before_tabs: Vec<Tab> = Vec::new();
                        let mut after_tabs: Vec<Tab> = Vec::new();
                        for prepared in primary_remaining {
                            let orig_idx = prepared.orig_idx;
                            let MaterializedRestoredTab {
                                new_tab,
                                dedup_match,
                                recovered,
                                conflict,
                            } = self.materialize_prepared_tab(PRIMARY_WINDOW_KEY, prepared);
                            if let Some(r) = recovered {
                                restore_state.primary_recovered_tabs.push((orig_idx, r));
                            }
                            if let Some(c) = conflict {
                                restore_state.primary_conflicts.push((orig_idx, c));
                            }
                            if let Some(tab) = new_tab {
                                if primary_secondary_orig_idx == Some(orig_idx) {
                                    primary_restored_secondary_tab_id = Some(tab.id);
                                }
                                if orig_idx < anchor_orig_idx {
                                    before_tabs.push(tab);
                                } else {
                                    after_tabs.push(tab);
                                }
                            } else if primary_secondary_orig_idx == Some(orig_idx)
                                && let Some((win_key, existing_id)) = dedup_match
                                && win_key == PRIMARY_WINDOW_KEY
                            {
                                primary_restored_secondary_tab_id = Some(existing_id);
                            }
                        }
                        if !before_tabs.is_empty() || !after_tabs.is_empty() {
                            self.with_window_slot(PRIMARY_WINDOW_KEY, |s| {
                                let prev_active_id = s.tabs.get(s.active).map(|t| t.id);
                                if let Some(mut anchor_pos) =
                                    s.tabs.iter().position(|t| t.id == anchor_tab_id)
                                {
                                    for tab in before_tabs {
                                        s.tabs.insert(anchor_pos, tab);
                                        anchor_pos += 1;
                                    }
                                    for (offset, tab) in after_tabs.into_iter().enumerate() {
                                        s.tabs.insert(anchor_pos + 1 + offset, tab);
                                    }
                                } else {
                                    for (insert_idx, tab) in
                                        before_tabs.into_iter().chain(after_tabs).enumerate()
                                    {
                                        s.tabs.insert(insert_idx, tab);
                                    }
                                }
                                if let Some(id) = prev_active_id
                                    && let Some(pos) = s.tabs.iter().position(|t| t.id == id)
                                {
                                    s.active = pos;
                                }
                            });
                        }
                    } else if !primary_remaining.is_empty() {
                        let mut new_tabs: Vec<Tab> = Vec::new();
                        let mut adjusted_active: usize = 0;
                        for (idx, prepared) in primary_remaining.into_iter().enumerate() {
                            let orig_idx = prepared.orig_idx;
                            let MaterializedRestoredTab {
                                new_tab,
                                recovered,
                                conflict,
                                ..
                            } = self.materialize_prepared_tab(PRIMARY_WINDOW_KEY, prepared);
                            if let Some(r) = recovered {
                                restore_state.primary_recovered_tabs.push((orig_idx, r));
                            }
                            if let Some(c) = conflict {
                                restore_state.primary_conflicts.push((orig_idx, c));
                            }
                            if let Some(tab) = new_tab {
                                if primary_secondary_orig_idx == Some(orig_idx) {
                                    primary_restored_secondary_tab_id = Some(tab.id);
                                }
                                if idx == primary_restored_active {
                                    adjusted_active = new_tabs.len();
                                }
                                new_tabs.push(tab);
                            }
                        }
                        if !new_tabs.is_empty() {
                            self.with_window_slot(PRIMARY_WINDOW_KEY, |s| {
                                if s.tabs.len() == 1 && s.tabs[0].is_empty() {
                                    s.tabs = new_tabs;
                                    s.active = adjusted_active.min(s.tabs.len().saturating_sub(1));
                                    s.sync_active_document_text_scale();
                                    s.sync_auto_folder_root();
                                } else {
                                    let prev_active_id = s.tabs.get(s.active).map(|t| t.id);
                                    for (i, tab) in new_tabs.into_iter().enumerate() {
                                        s.tabs.insert(i, tab);
                                    }
                                    if let Some(id) = prev_active_id
                                        && let Some(pos) = s.tabs.iter().position(|t| t.id == id)
                                    {
                                        s.active = pos;
                                    }
                                }
                            });
                        }
                    }

                    if primary_has_restored_window {
                        self.with_window_slot(PRIMARY_WINDOW_KEY, |s| {
                            if let Some(sec_id) = primary_restored_secondary_tab_id {
                                s.secondary_tab_id = Some(sec_id);
                            }
                            if let Some(ratio) = primary_doc_split_ratio {
                                s.doc_split_ratio = settings::sanitize_split_ratio(ratio);
                            }
                            s.sanitize_dual_pane_state();
                        });
                        self.apply_restored_primary_sidebar(
                            primary_sidebar_open,
                            primary_pinned_folder_root,
                        );
                    }

                    let mut secondary_recovered: Vec<RecoveredTabRef> = Vec::new();
                    let mut secondary_conflicts: Vec<RecoveryConflict> = Vec::new();
                    for sec_win in secondary_windows {
                        let candidate_key = format!("win-{}", self.next_window_id);
                        let mut new_tabs: Vec<Tab> = Vec::new();
                        let mut adjusted_active: usize = 0;
                        let mut restored_sec_tab_id: Option<u64> = None;
                        let sec_sidebar_open = sec_win.sidebar_open;
                        let sec_pinned_folder_root = sec_win.pinned_folder_root;
                        let sec_secondary_orig_idx = sec_win.secondary_orig_idx;
                        let sec_doc_split_ratio = sec_win.doc_split_ratio;
                        for (idx, prepared) in sec_win.tabs.into_iter().enumerate() {
                            let orig_idx = prepared.orig_idx;
                            let MaterializedRestoredTab {
                                new_tab,
                                recovered,
                                conflict,
                                ..
                            } = self.materialize_prepared_tab(&candidate_key, prepared);
                            if let Some(r) = recovered {
                                secondary_recovered.push(r);
                            }
                            if let Some(c) = conflict {
                                secondary_conflicts.push(c);
                            }
                            if let Some(tab) = new_tab {
                                if sec_secondary_orig_idx == Some(orig_idx) {
                                    restored_sec_tab_id = Some(tab.id);
                                }
                                if idx == sec_win.active_idx {
                                    adjusted_active = new_tabs.len();
                                }
                                new_tabs.push(tab);
                            }
                        }
                        if !new_tabs.is_empty() {
                            self.next_window_id += 1;
                            let active = adjusted_active.min(new_tabs.len().saturating_sub(1));
                            self.open_restored_secondary_window_with_key(
                                candidate_key,
                                new_tabs,
                                active,
                                restored_sec_tab_id,
                                sec_doc_split_ratio,
                                sec_sidebar_open,
                                sec_pinned_folder_root,
                                tx,
                            );
                        }
                    }

                    restore_state
                        .primary_recovered_tabs
                        .sort_by_key(|(orig_idx, _)| *orig_idx);
                    restore_state
                        .primary_conflicts
                        .sort_by_key(|(orig_idx, _)| *orig_idx);
                    let mut recovered_tabs: Vec<RecoveredTabRef> = restore_state
                        .primary_recovered_tabs
                        .into_iter()
                        .map(|(_, r)| r)
                        .collect();
                    recovered_tabs.extend(secondary_recovered);
                    let mut conflicts: Vec<RecoveryConflict> = restore_state
                        .primary_conflicts
                        .into_iter()
                        .map(|(_, c)| c)
                        .collect();
                    conflicts.extend(secondary_conflicts);
                    if !recovered_tabs.is_empty() || !conflicts.is_empty() {
                        self.recovery_prompt = Some(RecoveryPromptState {
                            recovered_tabs,
                            conflicts,
                            confirming_discard: false,
                        });
                    }

                    self.collect_open_dirty_recovery_file_names(
                        &restore_state.config_path,
                        &mut keep_recovery_files,
                    );
                    let recovery_dir = session::recovery_dir_path(&restore_state.config_path);
                    self.session_worker
                        .enqueue(SessionRecoveryJob::PruneRecoveryDir {
                            dir: recovery_dir,
                            keep_file_names: keep_recovery_files,
                        });
                    self.session_manifest_dirty = false;
                    self.session_manifest_save_at = None;
                    self.persist_session_manifest(false);
                    changed = true;
                }
            }
        }
        if changed {
            self.reconcile_file_watcher();
        }
        changed
    }

    pub(crate) fn restore_startup_session(&mut self, tx: &mut Tx) {
        let Some(cfg_path) = self.config_path.clone() else {
            return;
        };
        if self.should_use_async_doc_io() {
            let text_scale = self.effective_text_scale();
            self.startup_restore = Some(StartupRestoreState::new(cfg_path.clone()));
            self.startup_restore_worker.enqueue(StartupRestoreJob {
                config_path: cfg_path,
                restore_session_on_startup: self.restore_session_on_startup,
                text_scale,
                wake_handle: self.primary_handle.clone(),
            });
            return;
        }
        let manifest_path = session::session_manifest_path(&cfg_path);
        let Some(manifest) = session::load_session_manifest(&manifest_path) else {
            self.persist_session_manifest(false);
            return;
        };

        let unclean = !manifest.clean_shutdown;
        if !unclean && !self.restore_session_on_startup {
            let recovery_dir = session::recovery_dir_path(&cfg_path);
            self.session_worker
                .enqueue(SessionRecoveryJob::PruneRecoveryDir {
                    dir: recovery_dir,
                    keep_file_names: HashSet::new(),
                });
            self.persist_session_manifest(false);
            return;
        }

        let ctx = RestoreTabContext {
            cfg_path: &cfg_path,
            unclean,
            restore_session_on_startup: self.restore_session_on_startup,
            text_scale: self.effective_text_scale(),
        };
        let mut recovered_tabs: Vec<RecoveredTabRef> = Vec::new();
        let mut conflicts: Vec<RecoveryConflict> = Vec::new();
        let mut keep_recovery_files: HashSet<String> = HashSet::new();
        struct RestoredSyncWindow {
            key: String,
            tabs: Vec<Tab>,
            active: usize,
            secondary_tab_id: Option<u64>,
            doc_split_ratio: Option<f32>,
            sidebar_open: bool,
            pinned_folder_root: Option<PathBuf>,
        }
        let mut restored_windows: Vec<RestoredSyncWindow> = Vec::new();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();

        for win in &manifest.windows {
            let mut new_tabs: Vec<Tab> = Vec::new();
            let mut restored_active: usize = 0;
            let mut restored_secondary_tab_id: Option<u64> = None;

            for (orig_idx, ptab) in win.tabs.iter().enumerate() {
                let Some(prepared) = prepare_restored_tab(
                    &ctx,
                    win.tabs.len(),
                    orig_idx,
                    ptab,
                    &mut seen_paths,
                    &mut keep_recovery_files,
                ) else {
                    continue;
                };
                let tab_id = self.alloc_tab_id();
                let tab = match prepared.content {
                    Some(doc) => Tab::document(tab_id, *doc),
                    None => Tab::empty(tab_id),
                };
                match prepared.recovery {
                    PreparedRecoveryInfo::None => {}
                    PreparedRecoveryInfo::Recovered {
                        draft_id,
                        is_untitled,
                    } => {
                        recovered_tabs.push(RecoveredTabRef {
                            window_key: win.key.clone(),
                            tab_id,
                            draft_id,
                            is_untitled,
                        });
                    }
                    PreparedRecoveryInfo::Conflict {
                        path,
                        draft_id,
                        recovered_contents,
                        disk_fingerprint,
                    } => {
                        conflicts.push(RecoveryConflict {
                            window_key: win.key.clone(),
                            tab_id,
                            path,
                            draft_id,
                            recovered_contents,
                            disk_fingerprint,
                        });
                    }
                }
                if orig_idx == win.active {
                    restored_active = new_tabs.len();
                }
                if win.secondary_tab_index == Some(orig_idx) {
                    restored_secondary_tab_id = Some(tab_id);
                }
                new_tabs.push(tab);
            }

            if !new_tabs.is_empty() {
                restored_windows.push(RestoredSyncWindow {
                    key: win.key.clone(),
                    tabs: new_tabs,
                    active: restored_active,
                    secondary_tab_id: restored_secondary_tab_id,
                    doc_split_ratio: win.doc_split_ratio,
                    sidebar_open: win.sidebar_open,
                    pinned_folder_root: win.pinned_folder_root.clone(),
                });
            }
        }

        let mut primary_restored = false;
        for restored in restored_windows {
            if !primary_restored {
                self.tabs = restored.tabs;
                self.active = restored.active.min(self.tabs.len().saturating_sub(1));
                self.secondary_tab_id = restored.secondary_tab_id;
                self.focused_pane = ActivePane::Primary;
                if let Some(ratio) = restored.doc_split_ratio {
                    self.doc_split_ratio = settings::sanitize_split_ratio(ratio);
                }
                self.sanitize_dual_pane_state();
                self.apply_restored_primary_sidebar(
                    restored.sidebar_open,
                    restored.pinned_folder_root,
                );
                primary_restored = true;
            } else {
                let new_key = format!("win-{}", self.next_window_id);
                self.next_window_id += 1;
                for r in &mut recovered_tabs {
                    if r.window_key == restored.key {
                        r.window_key = new_key.clone();
                    }
                }
                for c in &mut conflicts {
                    if c.window_key == restored.key {
                        c.window_key = new_key.clone();
                    }
                }
                self.open_restored_secondary_window_with_key(
                    new_key,
                    restored.tabs,
                    restored.active,
                    restored.secondary_tab_id,
                    restored.doc_split_ratio,
                    restored.sidebar_open,
                    restored.pinned_folder_root,
                    tx,
                );
            }
        }

        if primary_restored {
            self.reconcile_file_watcher();
        }

        if !recovered_tabs.is_empty() || !conflicts.is_empty() {
            self.recovery_prompt = Some(RecoveryPromptState {
                recovered_tabs,
                conflicts,
                confirming_discard: false,
            });
        }

        let recovery_dir = session::recovery_dir_path(&cfg_path);
        self.session_worker
            .enqueue(SessionRecoveryJob::PruneRecoveryDir {
                dir: recovery_dir,
                keep_file_names: keep_recovery_files,
            });
        self.persist_session_manifest(false);
    }

    pub(crate) fn dismiss_recovery_prompt(&mut self, tx: &mut Tx) {
        if self.recovery_prompt.take().is_some() {
            self.restore_overlay_focus(OverlayKind::RecoveryPrompt, None, tx);
        }
    }

    pub(crate) fn begin_discard_recovery_prompt(&mut self, tx: &mut Tx) {
        if let Some(prompt) = &mut self.recovery_prompt {
            prompt.confirming_discard = true;
            crate::ui::focus_after_action(tx, "recovery-prompt-cancel-discard");
        }
    }

    pub(crate) fn cancel_discard_recovery_prompt(&mut self, tx: &mut Tx) {
        if let Some(prompt) = &mut self.recovery_prompt {
            prompt.confirming_discard = false;
            crate::ui::focus_after_action(tx, "recovery-prompt-discard");
        }
    }

    pub(crate) fn accept_recovery_prompt(&mut self, tx: &mut Tx) {
        let Some(prompt) = self.recovery_prompt.take() else {
            return;
        };
        for conflict in prompt.conflicts {
            let win_key = self
                .find_window_for_tab(conflict.tab_id)
                .unwrap_or(conflict.window_key);
            self.with_window_slot(&win_key, |s| {
                if let Some(tab) = s.tabs.iter_mut().find(|t| t.id == conflict.tab_id)
                    && let Some(doc) = tab.as_document_mut()
                {
                    doc.apply_recovered_contents(
                        conflict.recovered_contents,
                        conflict.disk_fingerprint,
                    );
                }
            });
        }
        self.mark_session_manifest_dirty();
        self.restore_overlay_focus(OverlayKind::RecoveryPrompt, None, tx);
    }

    pub(crate) fn discard_recovery_prompt(&mut self, tx: &mut Tx) {
        let Some(prompt) = self.recovery_prompt.take() else {
            return;
        };
        if !prompt.conflicts.is_empty() {
            for conflict in prompt.conflicts {
                self.delete_recovery_draft_by_id(&conflict.draft_id);
            }
        } else {
            for rec in prompt.recovered_tabs {
                self.delete_recovery_draft_by_id(&rec.draft_id);
                let Some(win_key) = self.find_window_for_tab(rec.tab_id) else {
                    continue;
                };
                if rec.is_untitled {
                    self.with_window_slot(&win_key, |s| {
                        s.close_tab_by_id(&rec.tab_id.to_string());
                    });
                } else {
                    self.with_window_slot(&win_key, |s| {
                        reload_tab_from_disk_force(s, rec.tab_id, tx);
                    });
                }
            }
        }
        self.mark_session_manifest_dirty();
        self.restore_overlay_focus(OverlayKind::RecoveryPrompt, None, tx);
    }

    pub(crate) fn reconcile_all_dirty_flags(&mut self) {
        self.apply_completed_dirty_reconciles();
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut()
                && doc.needs_dirty_reconcile()
            {
                doc.reconcile_dirty_flag();
            }
        }
        for (key, slot) in &mut self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut()
                    && doc.needs_dirty_reconcile()
                {
                    doc.reconcile_dirty_flag();
                }
            }
        }
    }

    pub(crate) fn reconcile_dirty_flags_for(&mut self, action: UnsavedConfirmAction) {
        if matches!(
            action,
            UnsavedConfirmAction::QuitApp | UnsavedConfirmAction::RestartForUpdate
        ) {
            self.reconcile_all_dirty_flags();
            return;
        }
        self.apply_completed_dirty_reconciles();
        let affected = self.affected_tab_ids(action);
        if affected.is_empty() {
            return;
        }
        for tab in &mut self.tabs {
            if affected.contains(&tab.id)
                && let Some(doc) = tab.as_document_mut()
                && doc.needs_dirty_reconcile()
            {
                doc.reconcile_dirty_flag();
            }
        }
    }

    pub(crate) fn dirty_tabs_for(&self, action: UnsavedConfirmAction) -> Vec<u64> {
        if matches!(
            action,
            UnsavedConfirmAction::QuitApp | UnsavedConfirmAction::RestartForUpdate
        ) {
            let mut ids = Vec::new();
            if self.is_window_open(&self.loaded_window) {
                ids.extend(
                    self.tabs
                        .iter()
                        .filter(|t| t.as_document().is_some_and(OpenDocument::is_dirty))
                        .map(|t| t.id),
                );
            }
            for (key, slot) in &self.other_windows {
                if !self.is_window_open(key) {
                    continue;
                }
                ids.extend(
                    slot.tabs
                        .iter()
                        .filter(|t| t.as_document().is_some_and(OpenDocument::is_dirty))
                        .map(|t| t.id),
                );
            }
            return ids;
        }
        let affected = self.affected_tab_ids(action);
        self.tabs
            .iter()
            .filter(|t| {
                affected.contains(&t.id) && t.as_document().is_some_and(OpenDocument::is_dirty)
            })
            .map(|t| t.id)
            .collect()
    }

    pub(crate) fn request_close_tab_by_id(&mut self, id: &str) -> bool {
        let Some(tab_id) = self.tabs.iter().find(|t| t.key_id() == id).map(|t| t.id) else {
            return false;
        };
        let action = UnsavedConfirmAction::CloseTab(tab_id);
        self.reconcile_dirty_flags_for(action);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tab_by_id(id);
            false
        } else {
            self.open_unsaved_confirm(action);
            true
        }
    }

    pub(crate) fn request_close_other_tabs(&mut self, id: &str) -> bool {
        let Some(tab_id) = self.tabs.iter().find(|t| t.key_id() == id).map(|t| t.id) else {
            return false;
        };
        let action = UnsavedConfirmAction::CloseOtherTabs(tab_id);
        self.reconcile_dirty_flags_for(action);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_other_tabs(id);
            false
        } else {
            self.open_unsaved_confirm(action);
            true
        }
    }

    pub(crate) fn request_close_tabs_to_left(&mut self, id: &str) -> bool {
        let Some(tab_id) = self.tabs.iter().find(|t| t.key_id() == id).map(|t| t.id) else {
            return false;
        };
        let action = UnsavedConfirmAction::CloseTabsToLeft(tab_id);
        self.reconcile_dirty_flags_for(action);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tabs_to_left(id);
            false
        } else {
            self.open_unsaved_confirm(action);
            true
        }
    }

    pub(crate) fn request_close_tabs_to_right(&mut self, id: &str) -> bool {
        let Some(tab_id) = self.tabs.iter().find(|t| t.key_id() == id).map(|t| t.id) else {
            return false;
        };
        let action = UnsavedConfirmAction::CloseTabsToRight(tab_id);
        self.reconcile_dirty_flags_for(action);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tabs_to_right(id);
            false
        } else {
            self.open_unsaved_confirm(action);
            true
        }
    }

    pub(crate) fn request_close_active_tab(&mut self, tx: &Tx) -> bool {
        if self.tabs.len() == 1 && self.tabs[0].is_empty() {
            return false;
        }
        let id = self.active_tab().key_id();
        if self.request_close_tab_by_id(&id) {
            self.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
        }
        true
    }

    pub(crate) fn reorder_tab(&mut self, reorder: TabReorder) {
        self.tab_context_menu = None;
        let len = self.tabs.len();
        if reorder.from >= len || reorder.to >= len || reorder.from == reorder.to {
            return;
        }
        let primary_id = self.tabs[self.active].id;
        let tab = self.tabs.remove(reorder.from);
        self.tabs.insert(reorder.to, tab);
        if let Some(idx) = self.tabs.iter().position(|t| t.id == primary_id) {
            self.active = idx;
        }
        self.sanitize_dual_pane_state();
        self.mark_session_manifest_dirty();
    }

    pub(crate) fn cycle_tab(&mut self, delta: isize) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        let len = self.tabs.len();
        if len <= 1 {
            return;
        }
        self.commit_active_document_block();
        let cur_idx = self.focused_tab_index();
        let next_idx = (cur_idx as isize + delta).rem_euclid(len as isize) as usize;
        let next_id = self.tabs[next_idx].key_id();
        self.select_tab_by_id(&next_id);
        self.mark_session_manifest_dirty();
    }

    pub(crate) fn open_document_in_tab(&mut self, doc: OpenDocument) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        self.drag_over = false;
        if let DocumentOrigin::File(ref path) = doc.origin
            && let Some(idx) = self.tabs.iter().position(|t| {
                t.as_document().is_some_and(|d| {
                    d.path().is_some_and(|p| {
                        crate::windows::cached_paths_match(
                            p,
                            d.canonical_path(),
                            path,
                            doc.canonical_path(),
                        )
                    })
                })
            })
        {
            self.commit_active_document_block();
            if let TabContent::Document(existing) = &mut self.tabs[idx].content
                && !existing.is_dirty()
            {
                **existing = doc;
            }
            let existing_key = self.tabs[idx].key_id();
            self.select_tab_by_id(&existing_key);
            self.mark_session_manifest_dirty();
            self.reconcile_file_watcher();
            return;
        }
        self.commit_active_document_block();
        if self.active_tab().is_empty() {
            let idx = self.focused_tab_index();
            self.tabs[idx].content = TabContent::Document(Box::new(doc));
        } else {
            let id = self.alloc_tab_id();
            self.tabs.push(Tab::document(id, doc));
            if self.focused_pane == ActivePane::Secondary && self.has_secondary_pane() {
                self.secondary_tab_id = Some(id);
            } else {
                self.active = self.tabs.len() - 1;
            }
        }
        self.sanitize_dual_pane_state();
        self.mark_session_manifest_dirty();
        self.sync_active_document_text_scale();
        self.sync_auto_folder_root();
        self.reconcile_file_watcher();
    }

    pub(crate) fn toggle_sidebar(&mut self) {
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        if self.sidebar_open {
            self.sidebar_open = false;
            self.mark_session_manifest_dirty();
            self.reconcile_file_watcher();
            return;
        }
        self.sidebar_open = true;
        self.mark_session_manifest_dirty();
        if self.sidebar_mode == SidebarMode::Files {
            let prev_root = self.folder_tree.root.clone();
            self.sync_auto_folder_root();
            if self.folder_tree.root.is_some() && self.folder_tree.root == prev_root {
                self.refresh_folder_tree();
            }
        } else if self.sidebar_mode == SidebarMode::Search {
            self.sync_auto_folder_root();
            if !self.workspace_search.query.text.is_empty()
                && self.workspace_search.searched_root != self.folder_tree.root
            {
                self.dispatch_workspace_search_now();
            }
        } else if self.sidebar_mode == SidebarMode::Backlinks
            || self.sidebar_mode == SidebarMode::Tags
        {
            self.sync_auto_folder_root();
            self.ensure_link_index();
        } else if let Some(document) = self.active_document_mut()
            && document.mode.uses_source_buffer()
        {
            document.refresh_source_headings_if_dirty();
        }
        self.reconcile_file_watcher();
    }

    pub(crate) fn set_sidebar_mode(&mut self, mode: SidebarMode) {
        if self.sidebar_mode == mode {
            return;
        }
        self.sidebar_mode = mode;
        if mode == SidebarMode::Files {
            let prev_root = self.folder_tree.root.clone();
            self.sync_auto_folder_root();
            if self.folder_tree.root.is_some() && self.folder_tree.root == prev_root {
                self.refresh_folder_tree();
            }
        } else if mode == SidebarMode::Search {
            self.sync_auto_folder_root();
            if !self.workspace_search.query.text.is_empty()
                && self.workspace_search.searched_root != self.folder_tree.root
            {
                self.dispatch_workspace_search_now();
            }
        } else if mode == SidebarMode::Backlinks || mode == SidebarMode::Tags {
            self.sync_auto_folder_root();
            self.ensure_link_index();
        } else if let Some(document) = self.active_document_mut()
            && document.mode.uses_source_buffer()
        {
            document.refresh_source_headings_if_dirty();
        }
        self.reconcile_file_watcher();
        self.persist_config();
    }

    fn enqueue_folder_scan_job(&mut self, dir: PathBuf, ancestor_canonicals: Vec<PathBuf>) {
        let job = FolderScanJob {
            window_key: self.loaded_window.clone(),
            dir,
            ancestor_canonicals,
            scan_gen: self.folder_tree.scan_gen,
            wake_handle: self.primary_handle.clone(),
        };
        self.folder_scan_worker.enqueue(job);
    }

    pub(crate) fn open_folder(&mut self, path: &Path) {
        self.outline_drag = None;
        self.files_menu = None;
        self.clear_overlay_focus(OverlayKind::FilesMenu);
        self.reset_outline_minimap_state();
        let root = path.to_path_buf();
        record_recent_folder(&mut self.recent_folders, root.clone());
        self.folder_tree.set_root(root.clone(), true);
        let ancestors = self.folder_tree.ancestor_canonicals_for(&root);
        self.enqueue_folder_scan_job(root.clone(), ancestors);
        self.enqueue_link_index_full_scan();
        self.sidebar_open = true;
        if self.sidebar_mode == SidebarMode::Search {
            self.workspace_search.clear_results();
            if !self.workspace_search.query.text.is_empty() {
                self.dispatch_workspace_search_now();
            }
        } else if self.sidebar_mode != SidebarMode::Files {
            self.sidebar_mode = SidebarMode::Files;
        }
        self.persist_config();
        self.errors.clear_open_dialog();
        self.errors.clear_open_folder(&root);
        self.mark_session_manifest_dirty();
        self.reconcile_file_watcher();
    }

    pub(crate) fn open_recent_folder_from_menu(&mut self, path: &Path, tx: &mut Tx) -> bool {
        let entry = self.remove_overlay_focus(OverlayKind::FilesMenu);
        let ok = self.open_recent_folder(path);
        if let Some(entry) = entry {
            self.push_overlay_focus(OverlayKind::FilesMenu, entry.trigger_key, entry.keyboard);
        }
        self.restore_overlay_focus(OverlayKind::FilesMenu, Some("files-folder-switcher"), tx);
        ok
    }

    pub(crate) fn open_recent_folder(&mut self, path: &Path) -> bool {
        self.files_menu = None;
        self.clear_overlay_focus(OverlayKind::FilesMenu);
        match std::fs::read_dir(path) {
            Ok(_) => {
                self.open_folder(path);
                true
            }
            Err(err) => {
                self.recent_folders.retain(|p| p != path);
                self.persist_config();
                self.push_error(AppError::open_folder(path.to_path_buf(), &err));
                false
            }
        }
    }

    pub(crate) fn remove_recent_file_with_focus(&mut self, path: &Path, tx: &mut Tx) {
        let removed_idx = self.recent.iter().position(|p| p == path);
        if prune_recent_path(&mut self.recent, path) {
            self.persist_config();
            self.restore_focus_after_recent_change(true, removed_idx, tx);
        }
    }

    pub(crate) fn clear_recent_files_with_focus(&mut self, tx: &mut Tx) {
        if !self.recent.is_empty() {
            self.recent.clear();
            self.persist_config();
            self.restore_focus_after_recent_change(true, None, tx);
        }
    }

    pub(crate) fn remove_recent_folder_with_focus(&mut self, path: &Path, tx: &mut Tx) {
        let removed_idx = self.recent_folders.iter().position(|p| p == path);
        if prune_recent_path(&mut self.recent_folders, path) {
            self.persist_config();
            self.restore_focus_after_recent_change(false, removed_idx, tx);
        }
    }

    pub(crate) fn clear_recent_folders_with_focus(&mut self, tx: &mut Tx) {
        if !self.recent_folders.is_empty() {
            self.recent_folders.clear();
            self.persist_config();
            self.restore_focus_after_recent_change(false, None, tx);
        }
    }

    pub(crate) fn sync_auto_folder_root(&mut self) {
        if self.folder_tree.pinned {
            return;
        }
        let parent = self.active_document().and_then(|doc| {
            let from_canon = doc
                .canonical_path()
                .and_then(Path::parent)
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf);
            from_canon.or_else(|| {
                doc.path().and_then(|p| {
                    let par = p.parent().filter(|parent| !parent.as_os_str().is_empty());
                    par.map(Path::to_path_buf)
                        .or_else(|| std::env::current_dir().ok())
                })
            })
        });
        let Some(parent_dir) = parent else {
            return;
        };
        if self.folder_tree.root.as_deref() == Some(parent_dir.as_path()) {
            return;
        }
        self.folder_tree.set_root(parent_dir.clone(), false);
        let ancestors = self.folder_tree.ancestor_canonicals_for(&parent_dir);
        self.enqueue_folder_scan_job(parent_dir, ancestors);
        self.enqueue_link_index_full_scan();
        self.reconcile_file_watcher();
    }

    pub(crate) fn toggle_folder_expand(&mut self, dir: &Path) {
        if self.folder_tree.toggle_expand(dir) {
            let ancestors = self.folder_tree.ancestor_canonicals_for(dir);
            self.enqueue_folder_scan_job(dir.to_path_buf(), ancestors);
        }
        self.reconcile_file_watcher();
    }

    pub(crate) fn toggle_folder_show_all(&mut self) {
        self.folder_tree.toggle_show_all_files();
    }

    pub(crate) fn ensure_recursive_file_index(&mut self) {
        if !self.folder_tree.needs_recursive_index() {
            return;
        }
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        let show_all_files = self.folder_tree.show_all_files;
        let scan_gen = self.folder_tree.scan_gen;
        self.folder_tree.mark_recursive_index_loading();
        let job = RecursiveIndexJob {
            window_key: self.loaded_window.clone(),
            root,
            show_all_files,
            max_files: MAX_INDEXED_FILES,
            scan_gen,
            wake_handle: self.primary_handle.clone(),
        };
        self.folder_scan_worker.enqueue_recursive_index(job);
    }

    pub(crate) fn refresh_folder_tree(&mut self) {
        self.folder_tree.invalidate_file_index();
        if self
            .command_palette
            .as_ref()
            .is_some_and(|p| p.mode() == CommandPaletteMode::Files)
        {
            self.ensure_recursive_file_index();
            self.refresh_command_palette_cache();
        }
        if !self.sidebar_open || self.sidebar_mode != SidebarMode::Files {
            return;
        }
        let dirs = self.folder_tree.dirs_to_refresh();
        for (dir, ancestors) in dirs {
            self.enqueue_folder_scan_job(dir, ancestors);
        }
    }

    pub(crate) fn create_file_in_root(&mut self) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        match create_new_markdown_file(&root) {
            Ok(path) => {
                self.errors.clear_create_file(&root);
                self.refresh_folder_tree();
                self.refresh_link_index_for_file(&path);
                load_file(self, &path);
            }
            Err(e) => {
                self.push_error(AppError::create_file(root, &e));
            }
        }
    }

    pub(crate) fn create_file_in_root_from_template(
        &mut self,
        template: crate::templates::StarterTemplate,
    ) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        let content = template.markdown(self.appearance.language);
        match crate::folder_tree::create_new_markdown_file_with_content(
            &root,
            template.file_stem(),
            content,
        ) {
            Ok(path) => {
                self.errors.clear_create_file(&root);
                self.refresh_folder_tree();
                self.refresh_link_index_for_file(&path);
                load_file(self, &path);
            }
            Err(e) => {
                self.push_error(AppError::create_file(root, &e));
            }
        }
    }

    pub(crate) fn ensure_link_index(&mut self) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        if self.folder_tree.link_index.needs_scan(&root) {
            self.enqueue_link_index_full_scan();
        }
    }

    pub(crate) fn enqueue_link_index_full_scan(&mut self) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        let index_gen = self.folder_tree.link_index.mark_loading(root.clone());
        let job = crate::wikilink::LinkIndexFullScanJob {
            window_key: self.loaded_window.clone(),
            root,
            index_gen,
            max_files: crate::wikilink::MAX_LINK_INDEX_FILES,
            max_file_bytes: crate::wikilink::MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: self.primary_handle.clone(),
        };
        self.link_index_worker.enqueue_full_scan(job);
    }

    fn open_window_keys_for_workspace(
        &self,
        path: &Path,
        path_canonical: Option<&Path>,
    ) -> Vec<String> {
        let mut keys = Vec::new();
        if self.is_window_open(&self.loaded_window)
            && workspace_contains_path(&self.folder_tree, path, path_canonical)
        {
            keys.push(self.loaded_window.clone());
        }
        for (key, slot) in &self.other_windows {
            if self.is_window_open(key)
                && workspace_contains_path(&slot.folder_tree, path, path_canonical)
            {
                keys.push(key.clone());
            }
        }
        keys
    }

    fn refresh_link_index_for_file_in_current_window(
        &mut self,
        path: &Path,
        canonical_path: Option<PathBuf>,
    ) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        if !self.folder_tree.link_index.loaded {
            if !self.folder_tree.link_index.loading {
                self.enqueue_link_index_full_scan();
            }
            return;
        }
        let index_gen = self.folder_tree.link_index.index_gen;
        let job = crate::wikilink::LinkIndexFileRefreshJob {
            window_key: self.loaded_window.clone(),
            root,
            file_path: path.to_path_buf(),
            canonical_path,
            index_gen,
            max_file_bytes: crate::wikilink::MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: self.primary_handle.clone(),
        };
        self.link_index_worker.enqueue_file_refresh(job);
    }

    pub(crate) fn toggle_tag_expanded(&mut self, normalized_tag: &str) {
        if !self.folder_tree.expanded_tags.remove(normalized_tag) {
            self.folder_tree
                .expanded_tags
                .insert(normalized_tag.to_owned());
        }
        self.folder_tree.rebuild_flat_tag_rows();
    }

    pub(crate) fn toggle_tag_sort_order(&mut self) {
        self.folder_tree.tag_sort = match self.folder_tree.tag_sort {
            crate::wikilink::TagSortOrder::NameAsc => crate::wikilink::TagSortOrder::CountDesc,
            crate::wikilink::TagSortOrder::CountDesc => crate::wikilink::TagSortOrder::NameAsc,
        };
        self.folder_tree.rebuild_flat_tag_rows();
    }

    pub(crate) fn search_by_tag(&mut self, display_tag: &str, tx: &mut Tx) {
        let query = format!("tag:#{display_tag}");
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        self.sidebar_open = true;
        if self.sidebar_mode != SidebarMode::Search {
            self.sidebar_mode = SidebarMode::Search;
            self.persist_config();
        }
        self.sync_auto_folder_root();
        let len = query.len();
        self.workspace_search.query = rune::TextEdit::new(query);
        self.workspace_search.query.focused = true;
        self.workspace_search.query.set_selection(len, len);
        tx.focus("workspace-search-input", false);
        self.dispatch_workspace_search_now();
    }

    pub(crate) fn refresh_link_index_for_file_with_canonical(
        &mut self,
        path: &Path,
        canonical_path: Option<PathBuf>,
    ) {
        let window_keys = self.open_window_keys_for_workspace(path, canonical_path.as_deref());
        for win_key in window_keys {
            self.with_window_slot(&win_key, |s| {
                s.refresh_link_index_for_file_in_current_window(path, canonical_path.clone());
            });
        }
    }

    pub(crate) fn refresh_link_index_for_file(&mut self, path: &Path) {
        self.refresh_link_index_for_file_with_canonical(path, None);
    }

    pub(crate) fn enqueue_link_index_full_scan_for_path(
        &mut self,
        path: &Path,
        path_canonical: Option<&Path>,
    ) {
        let window_keys = self.open_window_keys_for_workspace(path, path_canonical);
        for win_key in window_keys {
            self.with_window_slot(&win_key, |s| {
                s.enqueue_link_index_full_scan();
            });
        }
    }

    pub(crate) fn prune_link_index_for_deleted_path(
        &mut self,
        path: &Path,
        path_canonical: Option<&Path>,
    ) {
        let window_keys = self.open_window_keys_for_workspace(path, path_canonical);
        for win_key in window_keys {
            self.with_window_slot(&win_key, |s| {
                if s.folder_tree.link_index.loading {
                    s.enqueue_link_index_full_scan();
                } else if s.folder_tree.link_index.loaded {
                    let pruned = s
                        .folder_tree
                        .link_index
                        .prune_deleted_path(path, path_canonical);
                    if pruned
                        && s.folder_tree.link_index.tag_tree.is_empty()
                        && !s.folder_tree.flat_tag_rows.is_empty()
                    {
                        s.folder_tree.rebuild_flat_tag_rows();
                    }
                    if let Some(root) = s.folder_tree.link_index.root.clone() {
                        s.link_index_worker.prune_deleted_path(
                            &win_key,
                            root,
                            s.folder_tree.link_index.index_gen,
                            path.to_path_buf(),
                            path_canonical.map(Path::to_path_buf),
                            s.primary_handle.clone(),
                        );
                    }
                }
            });
        }
    }

    pub(crate) fn invalidate_link_rewrite_undo_for_path(
        &mut self,
        path: &Path,
        canonical: Option<&Path>,
    ) {
        if self
            .link_rewrite_undo
            .as_ref()
            .is_some_and(|batch| batch.references_path(path, canonical))
        {
            self.link_rewrite_undo = None;
            if let Some(notice) = &mut self.link_rewrite_notice
                && matches!(
                    notice.kind,
                    crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: true }
                )
            {
                notice.kind =
                    crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: false };
            }
        }
    }

    pub(crate) fn enqueue_link_rewrite_for_rename(
        &mut self,
        entry: crate::link_rewrite::RenamedEntry,
    ) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        let batch_id = self.next_link_rewrite_batch_id;
        self.next_link_rewrite_batch_id = self.next_link_rewrite_batch_id.wrapping_add(1).max(1);

        // Collect all open file-backed tabs across all windows.
        let mut open_tabs = Vec::new();
        let collect_from =
            |tabs: &[Tab], out: &mut Vec<crate::link_rewrite::OpenTabRewriteInput>| {
                for tab in tabs {
                    if let Some(doc) = tab.as_document()
                        && let Some(path) = doc.path()
                    {
                        out.push(crate::link_rewrite::OpenTabRewriteInput {
                            tab_id: tab.id,
                            path: path.to_path_buf(),
                            canonical_path: doc.canonical_path().map(Path::to_path_buf),
                            markdown_text: doc.markdown_text(),
                            edit_rev: doc.edit_rev,
                            is_dirty: doc.is_dirty(),
                            line_ending: doc.line_ending,
                            disk_metadata: doc.disk_metadata,
                        });
                    }
                }
            };
        collect_from(&self.tabs, &mut open_tabs);
        for slot in self.other_windows.values() {
            collect_from(&slot.tabs, &mut open_tabs);
        }

        self.link_rewrite_undo = None;
        self.link_rewrite_notice = Some(crate::link_rewrite::LinkRewriteNotice::in_progress(
            strings(self.appearance.language)
                .link_rewrite_in_progress
                .to_owned(),
        ));

        self.link_rewrite_worker
            .enqueue_rewrite(crate::link_rewrite::LinkRewriteJobRequest {
                batch_id,
                window_key: self.loaded_window.clone(),
                root,
                entry,
                open_tabs,
                max_files: crate::wikilink::MAX_LINK_INDEX_FILES,
                max_file_bytes: crate::wikilink::MAX_LINK_INDEX_FILE_BYTES,
                wake_handle: self.primary_handle.clone(),
            });
    }

    pub(crate) fn apply_completed_link_rewrites(&mut self, tx: &mut Tx) -> bool {
        let results = self.link_rewrite_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut any_applied = false;
        for res in results {
            match res {
                crate::link_rewrite::LinkRewriteResult::RewriteCompleted {
                    batch_id,
                    window_key,
                    root,
                    renamed_files,
                    pre_rename_notes,
                    post_rename_notes,
                    closed_links_updated,
                    closed_files_updated,
                    closed_files_skipped,
                    closed_snapshots,
                    open_tab_outputs,
                } => {
                    any_applied = true;
                    let mut total_links = closed_links_updated;
                    let mut total_files = closed_files_updated;
                    let total_skipped = closed_files_skipped;
                    let mut tab_snapshots = Vec::new();
                    let mut clean_writes = Vec::new();
                    let mut lookup_index: Option<crate::link_rewrite::RenameLookupIndex<'_>> = None;

                    // Apply open-tab rewrites across all windows.
                    for out in open_tab_outputs {
                        let Some(tab_win_key) = self.find_window_for_tab(out.tab_id) else {
                            continue;
                        };
                        let applied_info = self.with_window_slot(&tab_win_key, |s| {
                            let tab_idx = s.tabs.iter().position(|t| t.id == out.tab_id)?;
                            let doc = s.tabs[tab_idx].as_document_mut()?;
                            let was_clean = !doc.is_dirty();

                            // If the tab was edited while the worker ran, recompute on its latest text.
                            let (rewritten_md, links_count) =
                                if doc.edit_rev == out.expected_edit_rev {
                                    (out.rewritten_markdown.clone(), out.links_updated)
                                } else {
                                    let current = doc.markdown_text();
                                    let index = lookup_index.get_or_insert_with(|| {
                                        crate::link_rewrite::RenameLookupIndex::new(
                                            &pre_rename_notes,
                                            &post_rename_notes,
                                            &renamed_files,
                                        )
                                    });
                                    let (rewritten, count) =
                                        crate::link_rewrite::rewrite_markdown_links_with_index(
                                            &current,
                                            &out.source_old_path,
                                            &out.source_new_path,
                                            &root,
                                            index,
                                        );
                                    (rewritten.into_owned(), count)
                                };

                            if links_count == 0
                                || !doc.apply_rewritten_markdown(rewritten_md.clone(), Some(tx))
                            {
                                return None;
                            }

                            let after_edit_rev = doc.edit_rev;
                            let mut clean_write = None;
                            let mut original_bytes = None;
                            if was_clean {
                                let encoded = crate::link_rewrite::encode_with_line_ending(
                                    &doc.markdown_text(),
                                    doc.line_ending,
                                );
                                doc.mark_clean_after_link_rewrite();
                                clean_write = Some(crate::link_rewrite::CleanTabDiskWrite {
                                    tab_id: out.tab_id,
                                    path: out.path.clone(),
                                    bytes: encoded,
                                    expected_disk_metadata: out.expected_disk_metadata,
                                });
                                original_bytes = Some(out.original_bytes.clone());
                            }

                            Some((
                                links_count,
                                crate::link_rewrite::LinkRewriteTabSnapshot {
                                    tab_id: out.tab_id,
                                    path: out.path.clone(),
                                    canonical_path: out.canonical_path.clone(),
                                    was_clean,
                                    after_edit_rev,
                                    original_bytes,
                                    rewritten_metadata: None,
                                    rewritten_fingerprint: None,
                                },
                                clean_write,
                            ))
                        });

                        if let Some((links_count, snap, clean_write)) = applied_info {
                            total_links += links_count;
                            total_files += 1;
                            tab_snapshots.push(snap);
                            if let Some(w) = clean_write {
                                clean_writes.push(w);
                            }
                        }
                    }

                    if !clean_writes.is_empty() {
                        self.link_rewrite_worker.enqueue_clean_tabs_write(
                            crate::link_rewrite::CleanTabsWriteJob {
                                batch_id,
                                writes: clean_writes,
                                wake_handle: self.primary_handle.clone(),
                            },
                        );
                    }

                    let undo_batch = crate::link_rewrite::LinkRewriteUndoBatch {
                        batch_id,
                        root: root.clone(),
                        closed_files: closed_snapshots,
                        open_tabs: tab_snapshots,
                    };
                    let can_undo = !undo_batch.is_empty();
                    self.link_rewrite_undo = can_undo.then_some(undo_batch);

                    let lang = self.appearance.language;
                    if self.is_window_open(&window_key) {
                        self.with_window_slot(&window_key, |s| {
                            if total_links > 0 || total_skipped > 0 {
                                let msg = crate::i18n::link_rewrite_completed_message(
                                    lang,
                                    total_links,
                                    total_files,
                                    total_skipped,
                                );
                                s.link_rewrite_notice =
                                    Some(crate::link_rewrite::LinkRewriteNotice::completed(
                                        msg, can_undo,
                                    ));
                            } else if s.link_rewrite_notice.as_ref().is_some_and(|n| {
                                n.kind == crate::link_rewrite::LinkRewriteNoticeKind::InProgress
                            }) {
                                s.link_rewrite_notice = None;
                            }
                            if s.folder_tree.root.as_deref() == Some(root.as_path()) {
                                s.enqueue_link_index_full_scan();
                            }
                        });
                    }
                }
                crate::link_rewrite::LinkRewriteResult::CleanTabsWritten { batch_id, written } => {
                    any_applied = true;
                    for (tab_id, meta, fp) in written {
                        if let Some(tab_win) = self.find_window_for_tab(tab_id) {
                            self.with_window_slot(&tab_win, |s| {
                                if let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id)
                                    && let Some(doc) = s.tabs[tab_idx].as_document_mut()
                                {
                                    doc.disk_metadata = Some(meta);
                                }
                            });
                        }
                        if let Some(batch) = &mut self.link_rewrite_undo
                            && batch.batch_id == batch_id
                            && let Some(snap) =
                                batch.open_tabs.iter_mut().find(|t| t.tab_id == tab_id)
                        {
                            snap.rewritten_metadata = Some(meta);
                            snap.rewritten_fingerprint = Some(fp);
                        }
                    }
                }
                crate::link_rewrite::LinkRewriteResult::UndoCompleted {
                    window_key,
                    root,
                    restored_files,
                    skipped_files,
                    restored_open_tabs,
                } => {
                    any_applied = true;
                    for (tab_id, meta) in restored_open_tabs {
                        if let Some(tab_win) = self.find_window_for_tab(tab_id) {
                            self.with_window_slot(&tab_win, |s| {
                                if let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id)
                                    && let Some(doc) = s.tabs[tab_idx].as_document_mut()
                                {
                                    doc.disk_metadata = Some(meta);
                                }
                            });
                        }
                    }
                    let lang = self.appearance.language;
                    if self.is_window_open(&window_key) {
                        self.with_window_slot(&window_key, |s| {
                            let msg = crate::i18n::link_rewrite_undone_message(
                                lang,
                                restored_files,
                                skipped_files,
                            );
                            s.link_rewrite_notice =
                                Some(crate::link_rewrite::LinkRewriteNotice::undone(msg));
                            if s.folder_tree.root.as_deref() == Some(root.as_path()) {
                                s.enqueue_link_index_full_scan();
                            }
                        });
                    }
                }
            }
        }
        any_applied
    }

    pub(crate) fn undo_last_link_rewrite(&mut self, tx: &mut Tx) -> bool {
        let Some(batch) = self.link_rewrite_undo.take() else {
            return false;
        };

        let mut restored_tabs_only = 0usize;
        let mut skipped_tabs = 0usize;
        let mut clean_tab_disk_restores = Vec::new();

        for tab_snap in batch.open_tabs {
            let Some(tab_win) = self.find_window_for_tab(tab_snap.tab_id) else {
                // Tab was closed; if it was clean and written to disk, restore on disk.
                if tab_snap.was_clean
                    && let (Some(orig), Some(fp)) =
                        (tab_snap.original_bytes, tab_snap.rewritten_fingerprint)
                {
                    clean_tab_disk_restores.push((
                        tab_snap.tab_id,
                        crate::link_rewrite::LinkRewriteFileSnapshot {
                            path: tab_snap.path,
                            canonical_path: tab_snap.canonical_path,
                            original_bytes: orig,
                            rewritten_metadata: tab_snap.rewritten_metadata,
                            rewritten_fingerprint: fp,
                        },
                    ));
                }
                continue;
            };

            let outcome = self.with_window_slot(&tab_win, |s| {
                let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_snap.tab_id) else {
                    return (false, false);
                };
                let Some(doc) = s.tabs[tab_idx].as_document_mut() else {
                    return (false, false);
                };
                if doc.edit_rev != tab_snap.after_edit_rev {
                    return (false, true);
                }
                if !doc.apply_undo(tx) {
                    return (false, true);
                }
                if tab_snap.was_clean {
                    doc.mark_clean_after_link_rewrite();
                }
                (true, false)
            });

            match outcome {
                (true, _) => {
                    if tab_snap.was_clean
                        && let (Some(orig), Some(fp)) =
                            (tab_snap.original_bytes, tab_snap.rewritten_fingerprint)
                    {
                        clean_tab_disk_restores.push((
                            tab_snap.tab_id,
                            crate::link_rewrite::LinkRewriteFileSnapshot {
                                path: tab_snap.path,
                                canonical_path: tab_snap.canonical_path,
                                original_bytes: orig,
                                rewritten_metadata: tab_snap.rewritten_metadata,
                                rewritten_fingerprint: fp,
                            },
                        ));
                    } else {
                        restored_tabs_only += 1;
                    }
                }
                (false, true) => {
                    skipped_tabs += 1;
                }
                (false, false) => {}
            }
        }

        if batch.closed_files.is_empty() && clean_tab_disk_restores.is_empty() {
            let msg = crate::i18n::link_rewrite_undone_message(
                self.appearance.language,
                restored_tabs_only,
                skipped_tabs,
            );
            self.link_rewrite_notice = Some(crate::link_rewrite::LinkRewriteNotice::undone(msg));
            if self.folder_tree.root.as_deref() == Some(batch.root.as_path()) {
                self.enqueue_link_index_full_scan();
            }
            return true;
        }

        self.link_rewrite_notice = Some(crate::link_rewrite::LinkRewriteNotice::undoing(
            strings(self.appearance.language)
                .link_rewrite_undoing
                .to_owned(),
        ));
        self.link_rewrite_worker
            .enqueue_undo(crate::link_rewrite::LinkRewriteUndoJob {
                window_key: self.loaded_window.clone(),
                root: batch.root,
                closed_files: batch.closed_files,
                clean_open_tabs: clean_tab_disk_restores,
                initial_restored: restored_tabs_only,
                initial_skipped: skipped_tabs,
                wake_handle: self.primary_handle.clone(),
            });
        true
    }

    pub(crate) fn apply_completed_link_index(&mut self) -> bool {
        let results = self.link_index_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        let mut any_applied = false;
        for res in results {
            match res {
                crate::wikilink::LinkIndexResult::FullScan {
                    window_key,
                    root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                } => {
                    if !self.is_window_open(&window_key) {
                        self.link_index_worker.clear_window(&window_key);
                        continue;
                    }
                    let (applied, retired) = self.with_window_slot(&window_key, |s| {
                        let (applied, retired) = s.folder_tree.link_index.apply_full_scan_retiring(
                            root,
                            root_canonical,
                            index_gen,
                            notes,
                            outgoing,
                            backlinks,
                            file_tags,
                            tag_tree,
                            total_unique_tags,
                            truncated,
                        );
                        if applied {
                            s.folder_tree.rebuild_flat_tag_rows();
                        }
                        (applied, retired)
                    });
                    if let Some(retired) = retired {
                        self.link_index_worker.retire_data(retired);
                    }
                    if applied {
                        any_applied = true;
                    }
                }
                crate::wikilink::LinkIndexResult::FileRefresh {
                    window_key,
                    root,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                } => {
                    if !self.is_window_open(&window_key) {
                        self.link_index_worker.clear_window(&window_key);
                        continue;
                    }
                    let (applied, retired, needs_full_scan) =
                        self.with_window_slot(&window_key, |s| {
                            let (applied, retired, needs_full_scan) =
                                s.folder_tree.link_index.apply_file_refresh_retiring(
                                    &root,
                                    index_gen,
                                    note,
                                    removed_path,
                                    removed_canonical,
                                    links,
                                    backlinks,
                                    tags,
                                    tag_tree,
                                );
                            if applied {
                                s.folder_tree.rebuild_flat_tag_rows();
                            }
                            (applied, retired, needs_full_scan)
                        });
                    if let Some(retired) = retired {
                        self.link_index_worker.retire_data(retired);
                    }
                    if needs_full_scan {
                        self.with_window_slot(&window_key, |s| {
                            s.enqueue_link_index_full_scan();
                        });
                    }
                    if applied {
                        any_applied = true;
                    }
                }
                crate::wikilink::LinkIndexResult::PruneDeletedPath {
                    window_key,
                    root,
                    index_gen,
                    backlinks,
                    tag_tree,
                } => {
                    if !self.is_window_open(&window_key) {
                        self.link_index_worker.clear_window(&window_key);
                        continue;
                    }
                    let (applied, retired, needs_full_scan) =
                        self.with_window_slot(&window_key, |s| {
                            let (applied, retired, needs_full_scan) = s
                                .folder_tree
                                .link_index
                                .apply_pruned_path_retiring(&root, index_gen, backlinks, tag_tree);
                            if applied {
                                s.folder_tree.rebuild_flat_tag_rows();
                            }
                            (applied, retired, needs_full_scan)
                        });
                    if let Some(retired) = retired {
                        self.link_index_worker.retire_data(retired);
                    }
                    if needs_full_scan {
                        self.with_window_slot(&window_key, |s| {
                            s.enqueue_link_index_full_scan();
                        });
                    }
                    if applied {
                        any_applied = true;
                    }
                }
            }
        }
        if any_applied {
            self.reconcile_file_watcher();
        }
        any_applied
    }

    pub(crate) fn apply_completed_folder_scans(&mut self) -> bool {
        let results = self.folder_scan_worker.drain_completed();
        let index_results = self.folder_scan_worker.drain_completed_indices();
        if results.is_empty() && index_results.is_empty() {
            return false;
        }
        let mut dirty_windows: Vec<String> = Vec::new();
        for res in results {
            if !self.is_window_open(&res.window_key) {
                continue;
            }
            let applied = self.with_window_slot(&res.window_key, |s| {
                s.folder_tree.insert_scan_result(
                    res.dir,
                    res.dir_canonical,
                    res.scan_gen,
                    res.outcome,
                )
            });
            if applied && !dirty_windows.contains(&res.window_key) {
                dirty_windows.push(res.window_key);
            }
        }
        for window_key in &dirty_windows {
            self.with_window_slot(window_key, |s| {
                s.folder_tree.rebuild_flat_rows();
            });
        }
        let mut index_applied = false;
        for res in index_results {
            if !self.is_window_open(&res.window_key) {
                continue;
            }
            let applied = self.with_window_slot(&res.window_key, |s| {
                let applied = s.folder_tree.apply_recursive_index_result(
                    res.root,
                    res.show_all_files,
                    res.scan_gen,
                    res.outcome,
                );
                if applied {
                    s.refresh_command_palette_cache();
                }
                applied
            });
            if applied {
                index_applied = true;
            }
        }
        !dirty_windows.is_empty() || index_applied
    }

    pub(crate) fn open_file_tree_context_menu_at(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        symlink_cycle: bool,
        row_key: String,
        x: f32,
        y: f32,
    ) {
        self.tab_context_menu = None;
        self.push_overlay_focus(OverlayKind::FileTreeContextMenu, row_key.clone(), false);
        self.file_tree_context_menu = Some(FileTreeContextMenuState {
            path,
            is_dir,
            symlink_cycle,
            row_key,
            x,
            y,
        });
    }

    pub(crate) fn open_file_tree_context_menu_for_anchor(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        symlink_cycle: bool,
        row_key: String,
        keyboard: bool,
        tx: &mut Tx,
    ) {
        self.tab_context_menu = None;
        self.push_overlay_focus(OverlayKind::FileTreeContextMenu, row_key.clone(), keyboard);
        let anchor_key = row_key.clone();
        let target_path = path.clone();
        self.file_tree_context_menu = Some(FileTreeContextMenuState {
            path,
            is_dir,
            symlink_cycle,
            row_key,
            x: 24.0,
            y: 120.0,
        });
        tx.read_layout(anchor_key, move |s: &mut State, rect, _| {
            if let Some([x, y, _, h]) = rect
                && let Some(menu) = &mut s.file_tree_context_menu
                && menu.path == target_path
            {
                menu.x = x + 16.0;
                menu.y = y + h;
            }
        });
    }

    pub(crate) fn dismiss_file_tree_context_menu(&mut self, tx: &mut Tx) -> bool {
        let Some(menu) = self.file_tree_context_menu.take() else {
            return false;
        };
        self.restore_overlay_focus(OverlayKind::FileTreeContextMenu, Some(&menu.row_key), tx);
        true
    }

    fn make_inline_text_edit(initial: String, is_dir: bool) -> rune::TextEdit {
        let stem_len = filename_stem_byte_len(&initial, is_dir);
        let mut edit = rune::TextEdit::new(initial);
        edit.anchor = 0;
        edit.focus = stem_len;
        edit
    }

    pub(crate) fn start_inline_create_file(
        &mut self,
        parent_dir: PathBuf,
        trigger_key: String,
        tx: &mut Tx,
    ) {
        self.file_tree_context_menu = None;
        self.clear_overlay_focus(OverlayKind::FileTreeContextMenu);
        if self.folder_tree.is_symlink_cycle_path(&parent_dir)
            || !self.folder_tree.is_path_within_root(&parent_dir)
        {
            self.push_error(AppError::file_tree_op(
                FileTreeOpKind::CreateFile,
                parent_dir,
                std::io::ErrorKind::PermissionDenied,
                "cannot create file in cyclic or out-of-root directory",
            ));
            return;
        }
        if self.folder_tree.ensure_expanded(&parent_dir) {
            let ancestors = self.folder_tree.ancestor_canonicals_for(&parent_dir);
            self.enqueue_folder_scan_job(parent_dir.clone(), ancestors);
        }
        let initial = default_new_file_name(&parent_dir);
        let edit = Self::make_inline_text_edit(initial, false);
        self.file_tree_inline_edit = Some(FileTreeInlineEditState {
            kind: FileTreeInlineEditKind::CreateFile {
                parent_dir: parent_dir.clone(),
            },
            edit,
            error: None,
            has_focused: false,
            trigger_key,
            rev: 1,
        });
        self.folder_tree
            .set_pending_inline_create(Some((parent_dir, false)));
        tx.focus_when_shown("files-inline-edit", false);
    }

    pub(crate) fn start_inline_create_folder(
        &mut self,
        parent_dir: PathBuf,
        trigger_key: String,
        tx: &mut Tx,
    ) {
        self.file_tree_context_menu = None;
        self.clear_overlay_focus(OverlayKind::FileTreeContextMenu);
        if self.folder_tree.is_symlink_cycle_path(&parent_dir)
            || !self.folder_tree.is_path_within_root(&parent_dir)
        {
            self.push_error(AppError::file_tree_op(
                FileTreeOpKind::CreateFolder,
                parent_dir,
                std::io::ErrorKind::PermissionDenied,
                "cannot create subfolder in cyclic or out-of-root directory",
            ));
            return;
        }
        if self.folder_tree.ensure_expanded(&parent_dir) {
            let ancestors = self.folder_tree.ancestor_canonicals_for(&parent_dir);
            self.enqueue_folder_scan_job(parent_dir.clone(), ancestors);
        }
        let initial = default_new_folder_name(&parent_dir);
        let edit = Self::make_inline_text_edit(initial, true);
        self.file_tree_inline_edit = Some(FileTreeInlineEditState {
            kind: FileTreeInlineEditKind::CreateFolder {
                parent_dir: parent_dir.clone(),
            },
            edit,
            error: None,
            has_focused: false,
            trigger_key,
            rev: 1,
        });
        self.folder_tree
            .set_pending_inline_create(Some((parent_dir, true)));
        tx.focus_when_shown("files-inline-edit", false);
    }

    pub(crate) fn start_inline_create_file_in_root(&mut self, trigger_key: &str, tx: &mut Tx) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        self.start_inline_create_file(root, trigger_key.to_owned(), tx);
    }

    pub(crate) fn start_inline_create_folder_in_root(&mut self, tx: &mut Tx) {
        let Some(root) = self.folder_tree.root.clone() else {
            return;
        };
        self.start_inline_create_folder(root, "files-new-folder".to_owned(), tx);
    }

    pub(crate) fn start_inline_rename(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        trigger_key: String,
        tx: &mut Tx,
    ) {
        self.file_tree_context_menu = None;
        self.clear_overlay_focus(OverlayKind::FileTreeContextMenu);
        if self.folder_tree.is_symlink_cycle_path(&path)
            || !self.folder_tree.is_path_within_root(&path)
        {
            self.push_error(AppError::file_tree_op(
                FileTreeOpKind::Rename,
                path,
                std::io::ErrorKind::PermissionDenied,
                "cannot rename cyclic or out-of-root entry",
            ));
            return;
        }
        let original_name = file_name(&path);
        let edit = Self::make_inline_text_edit(original_name.clone(), is_dir);
        self.folder_tree.set_pending_inline_create(None);
        self.file_tree_inline_edit = Some(FileTreeInlineEditState {
            kind: FileTreeInlineEditKind::Rename {
                path,
                is_dir,
                original_name,
            },
            edit,
            error: None,
            has_focused: false,
            trigger_key,
            rev: 1,
        });
        tx.focus_when_shown("files-inline-edit", false);
    }

    pub(crate) fn cancel_file_tree_inline_edit(&mut self, tx: &mut Tx) -> bool {
        let Some(inline) = self.file_tree_inline_edit.take() else {
            return false;
        };
        self.folder_tree.set_pending_inline_create(None);
        self.focus_validated_target(inline.trigger_key, true, tx);
        true
    }

    fn set_file_tree_inline_edit_error(&mut self, err: FileNameValidationError, tx: &mut Tx) {
        if let Some(st) = &mut self.file_tree_inline_edit {
            st.error = Some(err);
            st.rev = st.rev.wrapping_add(1);
        }
        tx.focus("files-inline-edit", false);
    }

    fn handle_file_tree_inline_edit_fs_error(
        &mut self,
        op: FileTreeOpKind,
        path: PathBuf,
        clear_pending_create: bool,
        err: std::io::Error,
        tx: &mut Tx,
    ) {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            self.set_file_tree_inline_edit_error(FileNameValidationError::AlreadyExists, tx);
        } else {
            self.file_tree_inline_edit = None;
            if clear_pending_create {
                self.folder_tree.set_pending_inline_create(None);
            }
            self.push_error(AppError::file_tree_op(
                op,
                path,
                err.kind(),
                err.to_string(),
            ));
        }
    }

    fn finish_file_tree_inline_create(
        &mut self,
        parent_dir: &Path,
        created_path: &Path,
        is_dir: bool,
        tx: &mut Tx,
    ) {
        self.file_tree_inline_edit = None;
        self.folder_tree.set_pending_inline_create(None);
        self.refresh_directory_and_tree(parent_dir);
        if !is_dir && is_markdown_file(created_path) {
            self.refresh_link_index_for_file(created_path);
            load_file(self, created_path);
        }
        let focus_key = if is_dir {
            format!("tree-dir-{}", created_path.to_string_lossy())
        } else {
            format!("tree-file-{}", created_path.to_string_lossy())
        };
        self.focus_validated_target(focus_key, true, tx);
    }

    pub(crate) fn commit_file_tree_inline_edit(&mut self, tx: &mut Tx) -> bool {
        let Some(root) = self.folder_tree.root.clone() else {
            self.file_tree_inline_edit = None;
            self.folder_tree.set_pending_inline_create(None);
            return false;
        };
        let root_canon = self.folder_tree.root_canonical.clone();
        let Some(inline) = self.file_tree_inline_edit.as_ref() else {
            return false;
        };
        let raw_name = inline.edit.text.clone();
        let kind = inline.kind.clone();
        let trigger_key = inline.trigger_key.clone();

        match kind {
            FileTreeInlineEditKind::CreateFile { parent_dir } => {
                match validate_entry_name(
                    &root,
                    root_canon.as_deref(),
                    &parent_dir,
                    &raw_name,
                    None,
                ) {
                    Ok(valid_name) => match create_named_file(&parent_dir, &valid_name) {
                        Ok(created_path) => {
                            self.finish_file_tree_inline_create(
                                &parent_dir,
                                &created_path,
                                false,
                                tx,
                            );
                            true
                        }
                        Err(e) => {
                            self.handle_file_tree_inline_edit_fs_error(
                                FileTreeOpKind::CreateFile,
                                parent_dir.join(&valid_name),
                                true,
                                e,
                                tx,
                            );
                            false
                        }
                    },
                    Err(err) => {
                        self.set_file_tree_inline_edit_error(err, tx);
                        false
                    }
                }
            }
            FileTreeInlineEditKind::CreateFolder { parent_dir } => {
                match validate_entry_name(
                    &root,
                    root_canon.as_deref(),
                    &parent_dir,
                    &raw_name,
                    None,
                ) {
                    Ok(valid_name) => match create_named_subfolder(&parent_dir, &valid_name) {
                        Ok(created_path) => {
                            self.finish_file_tree_inline_create(
                                &parent_dir,
                                &created_path,
                                true,
                                tx,
                            );
                            true
                        }
                        Err(e) => {
                            self.handle_file_tree_inline_edit_fs_error(
                                FileTreeOpKind::CreateFolder,
                                parent_dir.join(&valid_name),
                                true,
                                e,
                                tx,
                            );
                            false
                        }
                    },
                    Err(err) => {
                        self.set_file_tree_inline_edit_error(err, tx);
                        false
                    }
                }
            }
            FileTreeInlineEditKind::Rename {
                path,
                is_dir,
                original_name,
            } => {
                let Some(parent_dir) = path.parent().map(Path::to_path_buf) else {
                    self.file_tree_inline_edit = None;
                    return false;
                };
                if raw_name.trim() == original_name {
                    self.file_tree_inline_edit = None;
                    self.focus_validated_target(trigger_key, true, tx);
                    return true;
                }
                match validate_entry_name(
                    &root,
                    root_canon.as_deref(),
                    &parent_dir,
                    &raw_name,
                    Some(&path),
                ) {
                    Ok(valid_name) => {
                        let new_path = parent_dir.join(&valid_name);
                        let old_canon = std::fs::canonicalize(&path).ok();
                        match rename_entry(&path, &new_path) {
                            Ok(()) => {
                                let new_canon = std::fs::canonicalize(&new_path).ok();
                                self.file_tree_inline_edit = None;
                                self.sync_open_tabs_for_rename(
                                    &path,
                                    &new_path,
                                    old_canon.as_deref(),
                                    new_canon.as_deref(),
                                );
                                self.folder_tree.update_paths_for_rename(&path, &new_path);
                                self.refresh_directory_and_tree(&parent_dir);
                                if is_dir {
                                    self.enqueue_link_index_full_scan_for_path(
                                        &new_path,
                                        new_canon.as_deref(),
                                    );
                                } else {
                                    if is_markdown_file(&path) {
                                        self.prune_link_index_for_deleted_path(
                                            &path,
                                            old_canon.as_deref(),
                                        );
                                    }
                                    if is_markdown_file(&new_path) {
                                        self.refresh_link_index_for_file_with_canonical(
                                            &new_path,
                                            new_canon.clone(),
                                        );
                                    }
                                }
                                if self.auto_update_links_on_rename
                                    && (is_dir
                                        || is_markdown_file(&path)
                                        || is_markdown_file(&new_path))
                                {
                                    self.enqueue_link_rewrite_for_rename(
                                        crate::link_rewrite::RenamedEntry {
                                            old_path: path.clone(),
                                            new_path: new_path.clone(),
                                            old_canonical: old_canon,
                                            new_canonical: new_canon,
                                            is_dir,
                                        },
                                    );
                                }
                                self.reconcile_file_watcher();
                                let new_key = if is_dir {
                                    format!("tree-dir-{}", new_path.to_string_lossy())
                                } else {
                                    format!("tree-file-{}", new_path.to_string_lossy())
                                };
                                self.focus_validated_target(new_key, true, tx);
                                true
                            }
                            Err(e) => {
                                self.handle_file_tree_inline_edit_fs_error(
                                    FileTreeOpKind::Rename,
                                    path,
                                    false,
                                    e,
                                    tx,
                                );
                                false
                            }
                        }
                    }
                    Err(err) => {
                        self.set_file_tree_inline_edit_error(err, tx);
                        false
                    }
                }
            }
        }
    }

    pub(crate) fn refresh_directory_and_tree(&mut self, dir: &Path) {
        let ancestors = self.folder_tree.ancestor_canonicals_for(dir);
        self.enqueue_folder_scan_job(dir.to_path_buf(), ancestors);
        self.refresh_folder_tree();
    }

    pub(crate) fn request_duplicate_entry(
        &mut self,
        path: PathBuf,
        trigger_key: Option<&str>,
        tx: &mut Tx,
    ) {
        let menu_row_key = self.file_tree_context_menu.take().map(|m| m.row_key);
        let fallback = trigger_key.or(menu_row_key.as_deref());
        self.restore_overlay_focus(OverlayKind::FileTreeContextMenu, fallback, tx);
        if self.folder_tree.is_symlink_cycle_path(&path)
            || !self.folder_tree.is_path_within_root(&path)
        {
            self.push_error(AppError::file_tree_op(
                FileTreeOpKind::Duplicate,
                path,
                std::io::ErrorKind::PermissionDenied,
                "cannot duplicate cyclic or out-of-root entry",
            ));
            return;
        }
        self.file_tree_op_worker.enqueue(FileTreeOpJob {
            window_key: self.loaded_window.clone(),
            request: FileTreeOpRequest::Duplicate { source: path },
            wake_handle: self.primary_handle.clone(),
        });
    }

    pub(crate) fn request_reveal_entry(
        &mut self,
        path: PathBuf,
        trigger_key: Option<&str>,
        tx: &mut Tx,
    ) {
        let menu_row_key = self.file_tree_context_menu.take().map(|m| m.row_key);
        let fallback = trigger_key.or(menu_row_key.as_deref());
        self.restore_overlay_focus(OverlayKind::FileTreeContextMenu, fallback, tx);
        self.file_tree_op_worker.enqueue(FileTreeOpJob {
            window_key: self.loaded_window.clone(),
            request: FileTreeOpRequest::Reveal { path },
            wake_handle: self.primary_handle.clone(),
        });
    }

    pub(crate) fn copy_entry_path(&mut self, path: &Path, trigger_key: &str, tx: &mut Tx) {
        self.file_tree_context_menu = None;
        tx.copy(path.to_string_lossy().into_owned());
        self.restore_overlay_focus(OverlayKind::FileTreeContextMenu, Some(trigger_key), tx);
    }

    pub(crate) fn collect_dirty_tab_names_for_path(
        &self,
        target: &Path,
        target_canon: Option<&Path>,
    ) -> Vec<String> {
        let lang = self.appearance.language;
        let mut names = Vec::new();
        let mut check_tabs = |tabs: &[Tab]| {
            for tab in tabs {
                if let Some(doc) = tab.as_document()
                    && doc.is_dirty()
                    && Self::doc_matches_or_descends(doc, target, target_canon)
                {
                    names.push(tab.title(lang));
                }
            }
        };
        check_tabs(&self.tabs);
        for slot in self.other_windows.values() {
            check_tabs(&slot.tabs);
        }
        names
    }

    fn doc_matches_or_descends(
        doc: &OpenDocument,
        target: &Path,
        target_canon: Option<&Path>,
    ) -> bool {
        if let Some(p) = doc.path()
            && path_matches_or_descends(p, target)
        {
            return true;
        }
        if let (Some(dc), Some(tc)) = (doc.canonical_path(), target_canon)
            && path_matches_or_descends(dc, tc)
        {
            return true;
        }
        false
    }

    pub(crate) fn request_delete_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        trigger_key: String,
        keyboard: bool,
    ) {
        self.file_tree_context_menu = None;
        let ctx_focus = self.remove_overlay_focus(OverlayKind::FileTreeContextMenu);
        let inherited_keyboard = keyboard || ctx_focus.is_some_and(|e| e.keyboard);
        if self.folder_tree.is_symlink_cycle_path(&path)
            || !self.folder_tree.is_deletable_path_within_root(&path)
        {
            self.push_error(AppError::file_tree_op(
                FileTreeOpKind::Trash,
                path,
                std::io::ErrorKind::PermissionDenied,
                "cannot delete cyclic or out-of-root entry",
            ));
            return;
        }
        let target_canon = std::fs::canonicalize(&path).ok();
        let dirty_tab_names = self.collect_dirty_tab_names_for_path(&path, target_canon.as_deref());
        self.push_overlay_focus(
            OverlayKind::FileDeleteConfirm,
            trigger_key.clone(),
            inherited_keyboard,
        );
        self.file_delete_confirm = Some(FileDeleteConfirmState {
            path,
            is_dir,
            permanent_fallback: false,
            dirty_tab_names,
            fallback_reason: None,
            trigger_key,
        });
    }

    pub(crate) fn dismiss_file_delete_confirm(&mut self, tx: &mut Tx) -> bool {
        let Some(confirm) = self.file_delete_confirm.take() else {
            return false;
        };
        self.restore_overlay_focus(
            OverlayKind::FileDeleteConfirm,
            Some(&confirm.trigger_key),
            tx,
        );
        true
    }

    pub(crate) fn confirm_delete_entry(&mut self, tx: &mut Tx) {
        let Some(confirm) = self.file_delete_confirm.take() else {
            return;
        };
        let op_kind = if confirm.permanent_fallback {
            FileTreeOpKind::PermanentDelete
        } else {
            FileTreeOpKind::Trash
        };
        if self.folder_tree.is_symlink_cycle_path(&confirm.path)
            || !self
                .folder_tree
                .is_deletable_path_within_root(&confirm.path)
        {
            self.restore_overlay_focus(
                OverlayKind::FileDeleteConfirm,
                Some(&confirm.trigger_key),
                tx,
            );
            self.push_error(AppError::file_tree_op(
                op_kind,
                confirm.path,
                std::io::ErrorKind::PermissionDenied,
                "cannot delete cyclic or out-of-root entry",
            ));
            return;
        }
        let Some(root) = self.folder_tree.root.clone() else {
            self.restore_overlay_focus(
                OverlayKind::FileDeleteConfirm,
                Some(&confirm.trigger_key),
                tx,
            );
            self.push_error(AppError::file_tree_op(
                op_kind,
                confirm.path,
                std::io::ErrorKind::PermissionDenied,
                "cannot delete cyclic or out-of-root entry",
            ));
            return;
        };
        let root_canonical = self
            .folder_tree
            .root_canonical
            .clone()
            .or_else(|| std::fs::canonicalize(&root).ok());
        let canonical = std::fs::canonicalize(&confirm.path).ok();
        let request = if confirm.permanent_fallback {
            FileTreeOpRequest::PermanentDelete {
                root,
                root_canonical,
                path: confirm.path,
                canonical,
            }
        } else {
            FileTreeOpRequest::Trash {
                root,
                root_canonical,
                path: confirm.path,
                is_dir: confirm.is_dir,
                canonical,
                trigger_key: confirm.trigger_key.clone(),
            }
        };
        self.restore_overlay_focus(
            OverlayKind::FileDeleteConfirm,
            Some(&confirm.trigger_key),
            tx,
        );
        self.file_tree_op_worker.enqueue(FileTreeOpJob {
            window_key: self.loaded_window.clone(),
            request,
            wake_handle: self.primary_handle.clone(),
        });
    }

    pub(crate) fn sync_open_tabs_for_rename(
        &mut self,
        old_path: &Path,
        new_path: &Path,
        old_canon: Option<&Path>,
        new_canon: Option<&Path>,
    ) {
        let remap_tabs = |tabs: &mut [Tab]| {
            for tab in tabs {
                if let Some(doc) = tab.as_document_mut() {
                    let new_raw = doc
                        .path()
                        .and_then(|p| remap_renamed_path(p, old_path, new_path));
                    let new_c = doc
                        .canonical_path()
                        .and_then(|cp| {
                            old_canon
                                .zip(new_canon)
                                .and_then(|(oc, nc)| remap_renamed_path(cp, oc, nc))
                        })
                        .or_else(|| {
                            new_raw
                                .as_deref()
                                .and_then(|p| std::fs::canonicalize(p).ok())
                        });
                    if let Some(updated_raw) = new_raw {
                        doc.set_file_path(updated_raw, new_c);
                    } else if let (Some(oc), Some(nc), Some(dc)) =
                        (old_canon, new_canon, doc.canonical_path())
                        && let Some(mapped_c) = remap_renamed_path(dc, oc, nc)
                    {
                        doc.set_file_path(mapped_c.clone(), Some(mapped_c));
                    }
                }
            }
        };
        remap_tabs(&mut self.tabs);
        for slot in self.other_windows.values_mut() {
            remap_tabs(&mut slot.tabs);
            slot.folder_tree.update_paths_for_rename(old_path, new_path);
        }
        for recent_path in &mut self.recent {
            if let Some(mapped) = remap_renamed_path(recent_path, old_path, new_path) {
                *recent_path = mapped;
            }
        }
        self.mark_session_manifest_dirty();
    }

    pub(crate) fn sync_open_tabs_for_delete(
        &mut self,
        deleted_path: &Path,
        deleted_canon: Option<&Path>,
    ) {
        let window_keys: Vec<String> = std::iter::once(self.loaded_window.clone())
            .chain(self.other_windows.keys().cloned())
            .collect();
        for window_key in window_keys {
            self.with_window_slot(&window_key, |s| {
                let mut clean_ids_to_close = Vec::new();
                for tab in &mut s.tabs {
                    if let Some(doc) = tab.as_document_mut()
                        && Self::doc_matches_or_descends(doc, deleted_path, deleted_canon)
                    {
                        if doc.is_dirty() {
                            let orig = doc
                                .path()
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| deleted_path.to_path_buf());
                            doc.detach_as_untitled_duplicate(orig);
                        } else {
                            clean_ids_to_close.push(tab.key_id());
                        }
                    }
                }
                for key_id in clean_ids_to_close {
                    s.close_tab_by_id(&key_id);
                }
                s.folder_tree.prune_deleted_path(deleted_path);
            });
        }
        let recent_len = self.recent.len();
        self.recent
            .retain(|p| !path_matches_or_descends(p, deleted_path));
        if self.recent.len() != recent_len {
            self.persist_config();
        }
        self.mark_session_manifest_dirty();
    }

    pub(crate) fn apply_completed_file_tree_ops(&mut self) -> bool {
        let results = self.file_tree_op_worker.drain_completed();
        if results.is_empty() {
            return false;
        }
        for res in results {
            let target_window = if self.is_window_open(&res.window_key) {
                res.window_key
            } else {
                self.loaded_window.clone()
            };
            match res.outcome {
                FileTreeOpOutcome::Duplicated { source, created } => {
                    let parent = created
                        .parent()
                        .or_else(|| source.parent())
                        .map(Path::to_path_buf);
                    self.with_window_slot(&target_window, |s| {
                        if let Some(dir) = parent.as_deref() {
                            s.refresh_directory_and_tree(dir);
                        } else {
                            s.refresh_folder_tree();
                        }
                    });
                    let created_canon = std::fs::canonicalize(&created).ok();
                    if created.is_dir() {
                        self.enqueue_link_index_full_scan_for_path(
                            &created,
                            created_canon.as_deref(),
                        );
                    } else if is_markdown_file(&created) {
                        self.refresh_link_index_for_file_with_canonical(&created, created_canon);
                    }
                }
                FileTreeOpOutcome::Deleted { path, canonical } => {
                    let parent = path.parent().map(Path::to_path_buf);
                    self.sync_open_tabs_for_delete(&path, canonical.as_deref());
                    self.prune_link_index_for_deleted_path(&path, canonical.as_deref());
                    self.with_window_slot(&target_window, |s| {
                        if let Some(dir) = parent.as_deref() {
                            s.refresh_directory_and_tree(dir);
                        } else {
                            s.refresh_folder_tree();
                        }
                    });
                    self.reconcile_file_watcher();
                }
                FileTreeOpOutcome::TrashUnavailable {
                    path,
                    is_dir,
                    reason,
                    trigger_key,
                } => {
                    let target_canon = std::fs::canonicalize(&path).ok();
                    let dirty_tab_names =
                        self.collect_dirty_tab_names_for_path(&path, target_canon.as_deref());
                    self.with_window_slot(&target_window, |s| {
                        s.push_overlay_focus(
                            OverlayKind::FileDeleteConfirm,
                            trigger_key.clone(),
                            true,
                        );
                        s.file_delete_confirm = Some(FileDeleteConfirmState {
                            path,
                            is_dir,
                            permanent_fallback: true,
                            dirty_tab_names,
                            fallback_reason: Some(reason),
                            trigger_key,
                        });
                    });
                }
                FileTreeOpOutcome::Revealed => {}
                FileTreeOpOutcome::Failed {
                    op,
                    path,
                    kind,
                    detail,
                } => {
                    self.with_window_slot(&target_window, |s| {
                        s.push_error(AppError::file_tree_op(op, path, kind, detail));
                    });
                }
            }
        }
        true
    }

    pub(crate) fn open_workspace_search(&mut self, tx: &mut Tx) {
        self.outline_drag = None;
        self.reset_outline_minimap_state();
        self.sidebar_open = true;
        if self.sidebar_mode != SidebarMode::Search {
            self.sidebar_mode = SidebarMode::Search;
            self.persist_config();
        }
        self.sync_auto_folder_root();

        let prefill = if !self.workspace_search.query.focused {
            self.active_document()
                .and_then(OpenDocument::selected_single_line_text)
        } else {
            None
        };
        let mut should_search = false;
        if let Some(sel) = prefill
            && sel != self.workspace_search.query.text
        {
            self.workspace_search.query = rune::TextEdit::new(sel);
            should_search = true;
        }
        self.workspace_search.query.focused = true;
        let len = self.workspace_search.query.text.len();
        self.workspace_search.query.set_selection(0, len);
        tx.focus("workspace-search-input", false);

        if should_search
            || (!self.workspace_search.query.text.is_empty()
                && self.workspace_search.searched_root != self.folder_tree.root)
        {
            self.dispatch_workspace_search_now();
        }
    }

    pub(crate) fn schedule_workspace_search(&mut self, tx: &mut Tx) {
        if self.workspace_search.query.text.is_empty() {
            self.workspace_search.clear_results();
            return;
        }
        if self.folder_tree.root.is_none() {
            self.workspace_search.clear_results();
            return;
        }
        // Cancel any obsolete in-flight scan immediately while waiting for debounce.
        self.workspace_search.cancel_active();
        let due = tx.clock() + WORKSPACE_SEARCH_DEBOUNCE_SECS;
        self.workspace_search.debounce_at = Some(due);
        tx.wake_at(due);
    }

    pub(crate) fn clear_workspace_search_query(&mut self, tx: &mut Tx) {
        self.workspace_search.query = rune::TextEdit::default();
        self.workspace_search.query.focused = true;
        self.workspace_search.clear_results();
        tx.focus("workspace-search-input", false);
    }

    pub(crate) fn toggle_workspace_search_case(&mut self) {
        self.workspace_search.case_sensitive = !self.workspace_search.case_sensitive;
        self.dispatch_workspace_search_now();
    }

    pub(crate) fn toggle_workspace_search_whole_word(&mut self) {
        self.workspace_search.whole_word = !self.workspace_search.whole_word;
        self.dispatch_workspace_search_now();
    }

    pub(crate) fn toggle_workspace_search_regex(&mut self) {
        self.workspace_search.use_regex = !self.workspace_search.use_regex;
        self.dispatch_workspace_search_now();
    }

    pub(crate) fn toggle_workspace_search_file(&mut self, path: &Path) {
        self.workspace_search.toggle_file_collapsed(path);
    }

    pub(crate) fn snapshot_dirty_buffers(
        &mut self,
        root: &Path,
    ) -> HashMap<PathBuf, Arc<FingerprintSnapshot>> {
        let canonical_root = std::fs::canonicalize(root).ok();
        let matches_root = |path: &Path, canon: Option<&Path>| {
            path.starts_with(root)
                || canon.is_some_and(|c| c.starts_with(root))
                || canonical_root.as_deref().is_some_and(|cr| {
                    path.starts_with(cr) || canon.is_some_and(|c| c.starts_with(cr))
                })
        };

        let mut dirty = HashMap::new();
        let mut collect_tabs = |tabs: &mut [Tab]| {
            for tab in tabs {
                let Some(doc) = tab.as_document_mut() else {
                    continue;
                };
                if !doc.is_dirty() {
                    continue;
                }
                let Some(path) = doc.path() else {
                    continue;
                };
                let canon = doc.canonical_path();
                if !matches_root(path, canon) {
                    continue;
                }
                let path = path.to_path_buf();
                let canon = canon
                    .filter(|c| *c != path.as_path())
                    .map(Path::to_path_buf);
                let snapshot = doc.fingerprint_snapshot();
                if let Some(canon) = canon {
                    dirty.insert(canon, Arc::clone(&snapshot));
                }
                dirty.insert(path, snapshot);
            }
        };
        collect_tabs(&mut self.tabs);
        for (key, slot) in &mut self.other_windows {
            if self.window_meta.get(key).is_some_and(|m| m.open) {
                collect_tabs(&mut slot.tabs);
            }
        }
        dirty
    }

    pub(crate) fn dispatch_workspace_search_now(&mut self) {
        if self.workspace_search.query.text.is_empty() {
            self.workspace_search.clear_results();
            return;
        }
        let Some(root) = self.folder_tree.root.clone() else {
            self.workspace_search.clear_results();
            return;
        };
        let generation = self.workspace_search.begin_scan(root.clone());
        let dirty_buffers = self.snapshot_dirty_buffers(&root);
        let parsed = crate::workspace_search::parse_workspace_search_query(
            &self.workspace_search.query.text,
        );
        let indexed_tag_candidates = if !parsed.tag_filters.is_empty()
            && !parsed.has_invalid_tag
            && self.folder_tree.link_index.loaded
            && !self.folder_tree.link_index.truncated
            && !self.folder_tree.show_all_files
            && self.folder_tree.link_index.root.as_deref() == Some(root.as_path())
        {
            Some(
                self.folder_tree
                    .link_index
                    .notes_matching_tag_filters(&parsed.tag_filters),
            )
        } else {
            None
        };
        let job = WorkspaceSearchJob {
            window_key: self.loaded_window.clone(),
            root,
            query: self.workspace_search.query.text.clone(),
            case_sensitive: self.workspace_search.case_sensitive,
            whole_word: self.workspace_search.whole_word,
            use_regex: self.workspace_search.use_regex,
            show_all_files: self.folder_tree.show_all_files,
            generation,
            cancel_token: Arc::clone(&self.workspace_search.cancel_token),
            dirty_buffers,
            indexed_tag_candidates,
            wake_handle: self.primary_handle.clone(),
        };
        self.workspace_search_worker.enqueue(job);
    }

    pub(crate) fn apply_completed_workspace_search(&mut self) -> bool {
        let updates = self.workspace_search_worker.drain_completed();
        if updates.is_empty() {
            return false;
        }
        let mut changed = false;
        for update in updates {
            if !self.is_window_open(&update.window_key) {
                continue;
            }
            let win_key = update.window_key.clone();
            let applied =
                self.with_window_slot(&win_key, |s| s.workspace_search.apply_update(update));
            changed |= applied;
        }
        changed
    }

    pub(crate) fn poll_workspace_search(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = self.apply_completed_workspace_search();
        let mut due_windows = Vec::new();
        if let Some(due) = self.workspace_search.debounce_at {
            if now >= due {
                due_windows.push(self.loaded_window.clone());
            } else {
                tx.wake_at(due);
            }
        }
        for (key, slot) in &self.other_windows {
            if !self.window_meta.get(key).is_some_and(|m| m.open) {
                continue;
            }
            if let Some(due) = slot.workspace_search.debounce_at {
                if now >= due {
                    due_windows.push(key.clone());
                } else {
                    tx.wake_at(due);
                }
            }
        }
        for win_key in due_windows {
            self.with_window_slot(&win_key, |s| {
                s.workspace_search.debounce_at = None;
                s.dispatch_workspace_search_now();
            });
            changed = true;
        }
        if self.primary_handle.is_none() && self.workspace_search_worker.has_pending_or_in_flight()
        {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }

    pub(crate) fn open_workspace_search_match(
        &mut self,
        group_idx: usize,
        match_idx: usize,
        tx: &mut Tx,
    ) {
        let Some(group) = self.workspace_search.groups.get(group_idx) else {
            return;
        };
        let Some(m) = group.matches.get(match_idx) else {
            return;
        };
        let path = group.path.clone();
        let canonical_path = group.canonical_path.clone();
        let parsed_nav = crate::workspace_search::parse_workspace_search_query(
            &self.workspace_search.query.text,
        );
        let target = PendingDocumentNavigationTarget::SearchMatch(PendingSearchMatchTarget {
            byte_offset: m.byte_offset,
            match_idx,
            query: parsed_nav.text_query,
            case_sensitive: self.workspace_search.case_sensitive,
            whole_word: self.workspace_search.whole_word,
            use_regex: self.workspace_search.use_regex,
        });
        self.open_document_with_navigation(
            &path,
            canonical_path,
            target,
            OpenScope::Window,
            OpenPersistPolicy::Immediate,
            tx,
        );
    }

    pub(crate) fn open_backlink(&mut self, path: &Path, byte_offset: usize, tx: &mut Tx) {
        self.open_document_with_navigation(
            path,
            None,
            PendingDocumentNavigationTarget::BacklinkOffset { byte_offset },
            OpenScope::AcrossWindows,
            OpenPersistPolicy::Immediate,
            tx,
        );
    }

    pub(crate) fn open_heading_link(&mut self, path: &Path, heading: String, tx: &mut Tx) {
        self.open_document_with_navigation(
            path,
            Some(path.to_path_buf()),
            PendingDocumentNavigationTarget::Heading { heading },
            OpenScope::AcrossWindows,
            OpenPersistPolicy::Immediate,
            tx,
        );
    }

    fn find_open_tab_in_current_window(
        &self,
        path: &Path,
        canonical_path: Option<&Path>,
    ) -> Option<usize> {
        self.tabs.iter().position(|t| {
            t.as_document().is_some_and(|d| {
                d.path().is_some_and(|p| {
                    crate::windows::cached_paths_match(p, d.canonical_path(), path, canonical_path)
                })
            })
        })
    }

    fn find_open_tab_for_navigation(
        &self,
        path: &Path,
        canonical_path: Option<&Path>,
        scope: OpenScope,
    ) -> Option<(String, usize, Option<PathBuf>)> {
        if let Some(idx) = self.find_open_tab_in_current_window(path, canonical_path) {
            return Some((
                self.loaded_window.clone(),
                idx,
                canonical_path.map(Path::to_path_buf),
            ));
        }
        if scope == OpenScope::AcrossWindows
            && let Some((win_key, idx)) =
                self.find_open_file_cached_across_windows(path, canonical_path)
        {
            return Some((win_key, idx, canonical_path.map(Path::to_path_buf)));
        }
        if self.should_use_async_doc_io() || canonical_path.is_some() {
            return None;
        }
        let has_canonical = match scope {
            OpenScope::Window => self.tabs.iter().any(|t| {
                t.as_document()
                    .and_then(OpenDocument::canonical_path)
                    .is_some()
            }),
            OpenScope::AcrossWindows => self.has_any_cached_canonical_across_windows(),
        };
        if !has_canonical {
            return None;
        }
        let target_canonical = crate::windows::canonicalize_path(path)?;
        if let Some(idx) =
            self.find_open_tab_in_current_window(path, Some(target_canonical.as_path()))
        {
            return Some((self.loaded_window.clone(), idx, Some(target_canonical)));
        }
        if scope == OpenScope::AcrossWindows
            && let Some((win_key, idx)) =
                self.find_open_file_cached_across_windows(path, Some(target_canonical.as_path()))
        {
            return Some((win_key, idx, Some(target_canonical)));
        }
        None
    }

    pub(crate) fn open_document_with_navigation(
        &mut self,
        path: &Path,
        canonical_path: Option<PathBuf>,
        target: PendingDocumentNavigationTarget,
        scope: OpenScope,
        persist: OpenPersistPolicy,
        tx: &mut Tx,
    ) {
        if let Some((win_key, tab_idx, resolved_canonical)) =
            self.find_open_tab_for_navigation(path, canonical_path.as_deref(), scope)
        {
            self.pending_navigation = None;
            let same_window = win_key == self.loaded_window;
            let nav = PendingDocumentNavigation {
                path: path.to_path_buf(),
                canonical_path: resolved_canonical,
                target,
            };
            self.with_window_slot(&win_key, |s| {
                s.tab_context_menu = None;
                s.outline_drag = None;
                s.outline_minimap_open = false;
                if s.active != tab_idx {
                    s.commit_active_document_block();
                    s.active = tab_idx;
                    s.sync_active_document_text_scale();
                }
                s.errors.clear_for_path(path);
                s.pending_navigation = None;
                s.apply_navigation_if_active_matches(nav, None, tx);
            });
            if !same_window {
                self.note_window_focus(&win_key);
                tx.focus_window(win_key);
            }
            return;
        }

        self.pending_navigation = Some(PendingDocumentNavigation {
            path: path.to_path_buf(),
            canonical_path,
            target,
        });

        let loaded = load_file_with_persist_policy_and_scope(self, path, persist, scope);
        if !loaded {
            self.pending_navigation = None;
        } else if !self.should_use_async_doc_io() {
            self.apply_pending_navigation(tx);
            if self
                .pending_navigation
                .as_ref()
                .is_some_and(|nav| nav.path == path)
            {
                self.pending_navigation = None;
            }
        }
    }

    fn take_matching_pending_navigation(
        &mut self,
        opened_path: &Path,
        opened_canonical: Option<&Path>,
    ) -> Option<PendingDocumentNavigation> {
        let matches = self.pending_navigation.as_ref().is_some_and(|nav| {
            crate::windows::cached_paths_match(
                &nav.path,
                nav.canonical_path.as_deref(),
                opened_path,
                opened_canonical,
            )
        });
        if matches {
            self.pending_navigation.take()
        } else {
            None
        }
    }

    fn clear_pending_navigation_for_path(&mut self, path: &Path) {
        if self
            .pending_navigation
            .as_ref()
            .is_some_and(|nav| nav.path == path)
        {
            self.pending_navigation = None;
        }
    }

    pub(crate) fn apply_pending_navigation(&mut self, tx: &mut Tx) {
        let Some(nav) = self.pending_navigation.as_ref() else {
            return;
        };
        let matches_active = self.active_document().is_some_and(|doc| {
            doc.path().is_some_and(|p| {
                crate::windows::cached_paths_match(
                    p,
                    doc.canonical_path(),
                    &nav.path,
                    nav.canonical_path.as_deref(),
                )
            })
        });
        if !matches_active {
            return;
        }
        let Some(nav) = self.pending_navigation.take() else {
            return;
        };
        if let Some(doc) = self.active_document_mut() {
            Self::apply_document_navigation_target(doc, nav.target, tx);
        }
    }

    fn apply_pending_navigation_for_open(
        &mut self,
        opened_path: &Path,
        opened_canonical: Option<&Path>,
        tx: &mut Tx,
    ) {
        let Some(nav) = self.take_matching_pending_navigation(opened_path, opened_canonical) else {
            return;
        };
        self.apply_navigation_if_active_matches(nav, Some((opened_path, opened_canonical)), tx);
    }

    fn apply_navigation_if_active_matches(
        &mut self,
        nav: PendingDocumentNavigation,
        opened: Option<(&Path, Option<&Path>)>,
        tx: &mut Tx,
    ) {
        let matches_active = self.active_document().is_some_and(|doc| {
            doc.path().is_some_and(|p| {
                crate::windows::cached_paths_match(
                    p,
                    doc.canonical_path(),
                    &nav.path,
                    nav.canonical_path.as_deref(),
                ) || opened.is_some_and(|(opened_path, opened_canonical)| {
                    crate::windows::cached_paths_match(
                        p,
                        doc.canonical_path(),
                        opened_path,
                        opened_canonical,
                    )
                })
            })
        });
        if !matches_active {
            return;
        }
        if let Some(doc) = self.active_document_mut() {
            Self::apply_document_navigation_target(doc, nav.target, tx);
        }
    }

    fn apply_document_navigation_target(
        doc: &mut OpenDocument,
        target: PendingDocumentNavigationTarget,
        tx: &mut Tx,
    ) {
        match target {
            PendingDocumentNavigationTarget::SearchMatch(nav) => {
                if nav.query.is_empty() {
                    doc.jump_to_backlink_offset(nav.byte_offset, tx);
                    return;
                }

                doc.find_replace.open = true;
                doc.find_replace.query = rune::TextEdit::new(nav.query);
                doc.find_replace.case_sensitive = nav.case_sensitive;
                doc.find_replace.whole_word = nav.whole_word;
                doc.find_replace.use_regex = nav.use_regex;
                doc.refresh_find_matches();

                match doc.mode {
                    DocumentMode::Source | DocumentMode::Split => {
                        if !doc.find_replace.matches.is_empty() {
                            let best_idx = doc
                                .find_replace
                                .matches
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, loc)| match loc {
                                    MatchLocation::Source { range } => {
                                        range.start.abs_diff(nav.byte_offset)
                                    }
                                    _ => usize::MAX,
                                })
                                .map_or(0, |(i, _)| i);
                            doc.find_replace.current = best_idx;
                            doc.find_replace.bump_rev();
                        }
                        doc.jump_to_source_offset(nav.byte_offset, tx);
                    }
                    DocumentMode::Preview => {
                        if !doc.find_replace.matches.is_empty() {
                            let target_idx = doc
                                .blocks
                                .map_source_offset_to_block(nav.byte_offset)
                                .and_then(|(_, block_id, _)| {
                                    doc.find_replace
                                        .matches
                                        .iter()
                                        .position(|loc| loc.block_id() == Some(block_id))
                                })
                                .unwrap_or_else(|| {
                                    nav.match_idx
                                        .min(doc.find_replace.matches.len().saturating_sub(1))
                                });
                            doc.find_replace.current = target_idx;
                            doc.find_replace.bump_rev();
                            doc.scroll_to_current_find_match(tx);
                        } else if let Some((block_idx, _, _)) =
                            doc.blocks.map_source_offset_to_block(nav.byte_offset)
                        {
                            doc.unfold_ancestors_of_block(block_idx);
                            if let Some(row_key) = doc.cached_row_keys.get(block_idx).cloned() {
                                let scroll_key = doc.document_scroll_key();
                                let scoped_row = doc.scoped_row_key(&row_key);
                                tx.scroll_center_in(scroll_key, scoped_row);
                            }
                        }
                    }
                }
            }
            PendingDocumentNavigationTarget::BacklinkOffset { byte_offset } => {
                doc.jump_to_backlink_offset(byte_offset, tx);
            }
            PendingDocumentNavigationTarget::Heading { heading } => {
                doc.jump_to_heading_text(&heading, tx);
            }
        }
    }
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub(crate) fn parent_name(path: &Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

pub(crate) fn prune_recent_path(recent: &mut Vec<PathBuf>, path: &Path) -> bool {
    let before = recent.len();
    recent.retain(|p| p != path);
    recent.len() != before
}

pub(crate) fn record_recent(recent: &mut Vec<PathBuf>, path: PathBuf) {
    recent.retain(|p| p != &path);
    recent.insert(0, path);
    recent.truncate(MAX_RECENT_FILES);
}

pub(crate) fn record_recent_folder(recent_folders: &mut Vec<PathBuf>, path: PathBuf) {
    recent_folders.retain(|p| p != &path);
    recent_folders.insert(0, path);
    recent_folders.truncate(MAX_RECENT_FOLDERS);
}

pub(crate) fn load_file(s: &mut State, path: &Path) {
    load_file_with_persist(s, path, true);
}

pub(crate) fn load_file_with_persist(s: &mut State, path: &Path, persist: bool) -> bool {
    let policy = if persist {
        OpenPersistPolicy::Immediate
    } else {
        OpenPersistPolicy::None
    };
    load_file_with_persist_policy(s, path, policy)
}

pub(crate) fn load_file_with_persist_policy(
    s: &mut State,
    path: &Path,
    persist: OpenPersistPolicy,
) -> bool {
    load_file_with_persist_policy_and_scope(s, path, persist, OpenScope::Window)
}

pub(crate) fn load_file_with_persist_policy_and_scope(
    s: &mut State,
    path: &Path,
    persist: OpenPersistPolicy,
    scope: OpenScope,
) -> bool {
    s.outline_drag = None;
    s.outline_minimap_open = false;

    let use_async = s.should_use_async_doc_io();

    // Early deduplication: if this file is already open with unsaved edits in the
    // target window, activate it immediately without disk I/O or reparsing.
    // In async mode, limit UI-thread matching to exact raw paths so canonicalization
    // runs only on DocumentIoWorker; open_document_in_tab preserves dirty tabs on
    // completion.
    let mut dirty_match_idx = None;
    let mut any_dirty_with_canonical = false;
    for (idx, tab) in s.tabs.iter().enumerate() {
        if let Some(doc) = tab.as_document()
            && doc.is_dirty()
        {
            if doc.path() == Some(path) {
                dirty_match_idx = Some(idx);
                break;
            }
            if !use_async && doc.canonical_path().is_some() {
                any_dirty_with_canonical = true;
            }
        }
    }
    if !use_async
        && dirty_match_idx.is_none()
        && any_dirty_with_canonical
        && let Some(target_canonical) = crate::windows::canonicalize_path(path)
    {
        dirty_match_idx = s.tabs.iter().position(|t| {
            t.as_document().is_some_and(|d| {
                d.is_dirty() && d.canonical_path() == Some(target_canonical.as_path())
            })
        });
    }
    if let Some(idx) = dirty_match_idx {
        s.tab_context_menu = None;
        s.commit_active_document_block();
        s.active = idx;
        s.sync_active_document_text_scale();
        s.sync_auto_folder_root();
        record_recent(&mut s.recent, path.to_path_buf());
        match persist {
            OpenPersistPolicy::None => {}
            OpenPersistPolicy::Immediate => s.persist_config(),
            OpenPersistPolicy::Batch(batch_id) => s.note_open_batch_sync_loaded(batch_id),
        }
        s.errors.clear_for_path(path);
        return true;
    }

    let text_scale = s.effective_text_scale();
    if use_async {
        if let OpenPersistPolicy::Batch(batch_id) = persist {
            s.note_open_batch_enqueued(batch_id);
        }
        let window_key = s.loaded_window.clone();
        s.start_open_job(&window_key);
        let job = DocumentIoJob::Open {
            path: path.to_path_buf(),
            window_key,
            scope,
            persist,
            text_scale,
            wake_handle: s.primary_handle.clone(),
        };
        s.doc_io_worker.enqueue(job);
        return true;
    }

    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let path_buf = path.to_path_buf();
            let canonical_path = crate::windows::canonicalize_path(&path_buf);
            let disk_metadata = DiskMetadata::read_path(&path_buf);
            s.open_document_in_tab(
                OpenDocument::file_with_canonical_path(
                    contents,
                    path_buf.clone(),
                    canonical_path,
                    text_scale,
                )
                .with_disk_metadata(disk_metadata),
            );
            record_recent(&mut s.recent, path_buf);
            match persist {
                OpenPersistPolicy::None => {}
                OpenPersistPolicy::Immediate => s.persist_config(),
                OpenPersistPolicy::Batch(batch_id) => s.note_open_batch_sync_loaded(batch_id),
            }
            s.errors.clear_for_path(path);
            true
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound && prune_recent_path(&mut s.recent, path) {
                match persist {
                    OpenPersistPolicy::Batch(batch_id) => s.note_open_batch_sync_loaded(batch_id),
                    OpenPersistPolicy::Immediate | OpenPersistPolicy::None => s.persist_config(),
                }
            }
            s.push_error(AppError::read_file(path.to_path_buf(), &e, None, false));
            false
        }
    }
}

pub(crate) fn open_initial_paths(s: &mut State, paths: &[PathBuf]) {
    let batch_id = s.begin_open_batch();
    for path in paths {
        let s_str = path.to_string_lossy();
        if s_str.starts_with('-') && !path.exists() {
            continue;
        }
        if path.is_dir() {
            s.open_folder(path);
            continue;
        }
        let canonical = crate::windows::canonicalize_path(path);
        if let Some((win_key, idx)) =
            s.find_open_file_cached_across_windows(path, canonical.as_deref())
        {
            s.with_window_slot(&win_key, |s| {
                s.tab_context_menu = None;
                s.commit_active_document_block();
                s.active = idx;
                record_recent(&mut s.recent, path.clone());
                s.note_open_batch_sync_loaded(batch_id);
                s.errors.clear_for_path(path);
            });
            continue;
        }
        load_file_with_persist_policy_and_scope(
            s,
            path,
            OpenPersistPolicy::Batch(batch_id),
            OpenScope::AcrossWindows,
        );
    }
    s.finish_open_batch_enqueue(batch_id);
}

pub(crate) fn open_dialog_result(s: &mut State, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => {
            s.errors.clear_open_dialog();
            load_file(s, &path);
        }
        Ok(None) => {}
        Err(e) => {
            s.push_error(AppError::open_dialog(&e));
        }
    }
}

pub(crate) fn open_folder_dialog_result(s: &mut State, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => s.open_folder(&path),
        Ok(None) => {}
        Err(e) => {
            s.push_error(AppError::open_dialog(&e));
        }
    }
}

pub(crate) fn request_open_file(s: &mut State, tx: &mut Tx) {
    s.errors.clear_open_dialog();
    let t = strings(s.appearance.language);
    let options = FileDialogOptions {
        title: t.open_markdown_title.into(),
        filters: vec![
            (
                "Markdown".into(),
                vec!["md".into(), "markdown".into(), "mdx".into()],
            ),
            (t.all_files_filter.into(), vec!["*".into()]),
        ],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut State, result, _| {
        open_dialog_result(s, result);
    });
}

pub(crate) fn request_open_folder(s: &mut State, tx: &mut Tx) {
    s.errors.clear_open_dialog();
    let t = strings(s.appearance.language);
    let options = FileDialogOptions {
        title: t.open_folder_title.into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, result, _| {
        open_folder_dialog_result(s, result);
    });
}

pub(crate) fn pick_export_css_dialog_result(s: &mut State, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => {
            s.appearance.export_css_path = Some(path);
            s.persist_config();
        }
        Ok(None) => {}
        Err(e) => {
            s.push_error(AppError::open_dialog(&e));
        }
    }
}

pub(crate) fn request_pick_export_css(s: &mut State, tx: &mut Tx) {
    s.errors.clear_open_dialog();
    let t = strings(s.appearance.language);
    let directory = s
        .appearance
        .export_css_path
        .as_deref()
        .and_then(|p| p.parent())
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let options = FileDialogOptions {
        title: t.export_css_dialog_title.into(),
        directory,
        filters: vec![
            ("CSS".into(), vec!["css".into()]),
            (t.all_files_filter.into(), vec!["*".into()]),
        ],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut State, result, _| {
        pick_export_css_dialog_result(s, result);
    });
}

pub(crate) fn pick_attachment_folder_dialog_result(s: &mut State, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => {
            s.set_attachment_custom_folder(Some(path));
        }
        Ok(None) => {}
        Err(e) => {
            s.push_error(AppError::open_dialog(&e));
        }
    }
}

pub(crate) fn request_pick_attachment_folder(s: &mut State, tx: &mut Tx) {
    s.errors.clear_open_dialog();
    let t = strings(s.appearance.language);
    let directory = s
        .attachments
        .custom_folder
        .clone()
        .or_else(|| s.folder_tree.root.clone());
    let options = FileDialogOptions {
        title: t.attachment_custom_folder_dialog_title.into(),
        directory,
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, result, _| {
        pick_attachment_folder_dialog_result(s, result);
    });
}

pub(crate) fn open_blank_document(s: &mut State) {
    s.open_document_in_tab(OpenDocument::blank());
    s.errors.clear();
}

pub(crate) fn open_template_document(s: &mut State, template: crate::templates::StarterTemplate) {
    let markdown = template.markdown(s.appearance.language).to_owned();
    let doc = OpenDocument::from_template(markdown, s.effective_text_scale());
    s.open_document_in_tab(doc);
    s.errors.clear();
}

pub(crate) fn enqueue_document_save_for_tab_with_options(
    s: &mut State,
    tab_id: u64,
    path: PathBuf,
    force_overwrite: bool,
) -> Option<u64> {
    let wake_handle = s.primary_handle.clone();
    let (edit_rev, snapshot, staged_dirs, expected_disk_fingerprint, expected_disk_metadata) = {
        let doc = s
            .find_tab_any_window_mut(tab_id)
            .and_then(Tab::as_document_mut)?;
        if doc.mode.uses_source_buffer() {
            doc.flush_source_metadata(true);
            if doc.mode == DocumentMode::Split && doc.split_preview_dirty {
                doc.sync_split_preview_now();
            }
        }
        let saving_same_file = doc.path().is_some_and(|p| {
            p == path.as_path() || doc.canonical_path().is_some_and(|cp| cp == path.as_path())
        });
        let expected_disk_fingerprint = saving_same_file.then_some(doc.saved_fingerprint);
        let expected_disk_metadata = saving_same_file.then_some(doc.disk_metadata).flatten();
        (
            doc.edit_rev,
            doc.fingerprint_snapshot(),
            doc.staged_assets_dirs.clone(),
            expected_disk_fingerprint,
            expected_disk_metadata,
        )
    };
    let workspace_root = s.folder_tree.root.clone();
    let attachments = s.attachments.clone();
    let (job_id, coalesced) = s.doc_save_worker.enqueue(DocumentSaveJob {
        job_id: 0,
        tab_id,
        edit_rev,
        path,
        snapshot,
        staged_dirs,
        workspace_root,
        attachments,
        expected_disk_fingerprint,
        expected_disk_metadata,
        force_overwrite,
        is_auto_save: false,
        wake_handle,
    });
    if !coalesced {
        s.start_save_job(tab_id);
    } else {
        s.io_activity.saved_badge_by_tab.remove(&tab_id);
    }
    Some(job_id)
}

pub(crate) fn enqueue_document_save_for_tab(
    s: &mut State,
    tab_id: u64,
    path: PathBuf,
) -> Option<u64> {
    enqueue_document_save_for_tab_with_options(s, tab_id, path, false)
}

pub(crate) fn write_document_to_path_for_tab(s: &mut State, tab_id: u64, path: PathBuf) -> bool {
    enqueue_document_save_for_tab(s, tab_id, path).is_some()
}

#[cfg(test)]
pub(crate) fn write_document_to_path(s: &mut State, path: PathBuf) {
    let tab_id = s.active_tab().id;
    if write_document_to_path_for_tab(s, tab_id, path) {
        s.doc_save_worker.flush();
        let mut tx = Tx::default();
        s.apply_completed_document_saves(&mut tx);
    }
}

pub(crate) fn save_dialog_result_for_tab(s: &mut State, tab_id: u64, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => {
            if let Some(job_id) = enqueue_document_save_for_tab_with_options(s, tab_id, path, true)
            {
                if let Some(pending) = s.pending_after_save.as_mut() {
                    pending.awaiting_save_as = false;
                    pending.waiting_saves.insert(tab_id, job_id);
                }
            } else {
                s.pending_after_save = None;
            }
        }
        Ok(None) => {
            s.pending_after_save = None;
        }
        Err(e) => {
            s.pending_after_save = None;
            s.push_error(AppError::save_dialog(tab_id, &e));
        }
    }
}

pub(crate) fn request_save_as_for_tab(s: &mut State, tab_id: u64, tx: &mut Tx) {
    s.errors.clear_for_tab_save(tab_id);
    let lang = s.appearance.language;
    let t = strings(lang);
    let doc_ref = s.find_tab_any_window(tab_id).and_then(Tab::as_document);
    let default_name = doc_ref
        .map(|doc| doc.title(lang))
        .unwrap_or_else(|| t.untitled_doc.to_owned());
    let directory = doc_ref
        .and_then(OpenDocument::path)
        .and_then(|p| p.parent())
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let options = FileDialogOptions {
        title: t.save_markdown_title.into(),
        directory,
        file_name: Some(default_name),
        filters: vec![
            (
                "Markdown".into(),
                vec!["md".into(), "markdown".into(), "mdx".into()],
            ),
            (t.all_files_filter.into(), vec!["*".into()]),
        ],
        ..Default::default()
    };
    tx.save_file(options, move |s: &mut State, result, _| {
        save_dialog_result_for_tab(s, tab_id, result);
    });
}

pub(crate) fn request_save_as(s: &mut State, tx: &mut Tx) {
    let tab_id = s.active_tab().id;
    request_save_as_for_tab(s, tab_id, tx);
}

pub(crate) fn enqueue_export_for_tab(
    s: &mut State,
    tab_id: u64,
    format: ExportFormat,
    path: PathBuf,
    #[cfg(test)] browser_override: Option<Option<PathBuf>>,
) -> bool {
    if s.is_tab_exporting(tab_id, format) {
        return false;
    }
    let lang = s.appearance.language;
    let preset = s.active_theme_preset();
    let dark = preset.is_dark();
    let base_font = s.appearance.base_font.clone();
    let code_font = s.appearance.code_font.clone();
    let export_css_path = s.appearance.export_css_path.clone();
    let wake_handle = s.primary_handle.clone();
    let window_key = s
        .find_window_for_tab(tab_id)
        .unwrap_or_else(|| s.loaded_window.clone());
    let Some((title, snapshot, base_dir)) = s
        .find_tab_any_window_mut(tab_id)
        .and_then(Tab::as_document_mut)
        .map(|doc| {
            let doc_title = doc.title(lang);
            let stem = Path::new(&doc_title)
                .file_stem()
                .and_then(|st| st.to_str())
                .filter(|st| !st.is_empty())
                .unwrap_or(&doc_title)
                .to_owned();
            let base_dir = doc.path().and_then(Path::parent).map(Path::to_path_buf);
            (stem, doc.fingerprint_snapshot(), base_dir)
        })
    else {
        return false;
    };
    let mut options = HtmlExportOptions::new(
        title,
        dark,
        lang,
        base_font.as_deref(),
        code_font.as_deref(),
    )
    .with_preset(preset)
    .with_prose_width(s.appearance.prose_width)
    .with_custom_css_path(export_css_path);
    options.base_dir = base_dir;
    let in_progress_notice =
        ExportNotice::in_progress(export_in_progress_message(lang, format, &file_name(&path)));
    s.start_export_job(tab_id, ExportJobKind::Export(format));
    let apply_notice = |win: &mut State| {
        win.errors.clear_for_export(tab_id);
        win.export_notice = Some(in_progress_notice.clone());
    };
    if window_key == s.loaded_window || s.other_windows.contains_key(&window_key) {
        s.with_window_slot(&window_key, apply_notice);
    } else {
        apply_notice(s);
    }
    s.export_worker.enqueue(ExportJob {
        tab_id,
        window_key,
        kind: ExportJobKind::Export(format),
        path,
        snapshot,
        options,
        wake_handle,
        #[cfg(test)]
        browser_override,
    });
    true
}

pub(crate) fn enqueue_print_for_tab(
    s: &mut State,
    tab_id: u64,
    path_override: Option<PathBuf>,
) -> bool {
    if s.is_tab_printing(tab_id) {
        return false;
    }
    let lang = s.appearance.language;
    let preset = s.active_theme_preset();
    let dark = preset.is_dark();
    let base_font = s.appearance.base_font.clone();
    let code_font = s.appearance.code_font.clone();
    let export_css_path = s.appearance.export_css_path.clone();
    let wake_handle = s.primary_handle.clone();
    let window_key = s
        .find_window_for_tab(tab_id)
        .unwrap_or_else(|| s.loaded_window.clone());
    let Some((title, snapshot, base_dir)) = s
        .find_tab_any_window_mut(tab_id)
        .and_then(Tab::as_document_mut)
        .map(|doc| {
            let doc_title = doc.title(lang);
            let stem = Path::new(&doc_title)
                .file_stem()
                .and_then(|st| st.to_str())
                .filter(|st| !st.is_empty())
                .unwrap_or(&doc_title)
                .to_owned();
            let base_dir = doc.path().and_then(Path::parent).map(Path::to_path_buf);
            (stem, doc.fingerprint_snapshot(), base_dir)
        })
    else {
        return false;
    };
    let path = path_override.unwrap_or_else(|| temp_print_html_path(&title));
    let mut options = HtmlExportOptions::new(
        title,
        dark,
        lang,
        base_font.as_deref(),
        code_font.as_deref(),
    )
    .with_preset(preset)
    .with_prose_width(s.appearance.prose_width)
    .with_custom_css_path(export_css_path);
    options.auto_print = true;
    options.base_dir = base_dir;
    let in_progress_notice =
        ExportNotice::in_progress(print_in_progress_message(lang, &file_name(&path)));
    s.start_export_job(tab_id, ExportJobKind::Print);
    let apply_notice = |win: &mut State| {
        win.errors.clear_for_export(tab_id);
        win.export_notice = Some(in_progress_notice.clone());
    };
    if window_key == s.loaded_window || s.other_windows.contains_key(&window_key) {
        s.with_window_slot(&window_key, apply_notice);
    } else {
        apply_notice(s);
    }
    s.export_worker.enqueue(ExportJob {
        tab_id,
        window_key,
        kind: ExportJobKind::Print,
        path,
        snapshot,
        options,
        wake_handle,
        #[cfg(test)]
        browser_override: None,
    });
    true
}

pub(crate) fn export_dialog_result_for_tab(
    s: &mut State,
    tab_id: u64,
    format: ExportFormat,
    result: FileDialogResult,
) {
    match result {
        Ok(Some(path)) => {
            #[cfg(test)]
            let _ = enqueue_export_for_tab(s, tab_id, format, path, None);
            #[cfg(not(test))]
            let _ = enqueue_export_for_tab(s, tab_id, format, path);
        }
        Ok(None) => {}
        Err(e) => {
            s.push_error(AppError::save_dialog(tab_id, &e));
        }
    }
}

pub(crate) fn request_export_for_tab(
    s: &mut State,
    tab_id: u64,
    format: ExportFormat,
    tx: &mut Tx,
) {
    if s.is_tab_exporting(tab_id, format) {
        return;
    }
    s.errors.clear_for_export(tab_id);
    if !s.is_tab_exporting_any(tab_id) {
        s.export_notice = None;
    }
    let lang = s.appearance.language;
    let t = strings(lang);
    let Some(doc_ref) = s.find_tab_any_window(tab_id).and_then(Tab::as_document) else {
        return;
    };
    let default_name = default_export_file_name(&doc_ref.title(lang), format);
    let directory = doc_ref
        .path()
        .and_then(|p| p.parent())
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let (title, filters) = match format {
        ExportFormat::Html => (
            t.export_html_title.into(),
            vec![
                ("HTML".into(), vec!["html".into(), "htm".into()]),
                (t.all_files_filter.into(), vec!["*".into()]),
            ],
        ),
        ExportFormat::Pdf => (
            t.export_pdf_title.into(),
            vec![
                ("PDF".into(), vec!["pdf".into()]),
                (t.all_files_filter.into(), vec!["*".into()]),
            ],
        ),
    };
    let options = FileDialogOptions {
        title,
        directory,
        file_name: Some(default_name),
        filters,
        ..Default::default()
    };
    tx.save_file(options, move |s: &mut State, result, _| {
        export_dialog_result_for_tab(s, tab_id, format, result);
    });
}

pub(crate) fn request_export_active_document(s: &mut State, format: ExportFormat, tx: &mut Tx) {
    let tab_id = s.active_tab().id;
    request_export_for_tab(s, tab_id, format, tx);
}

pub(crate) fn request_print_for_tab(s: &mut State, tab_id: u64) -> bool {
    if s.is_tab_printing(tab_id) {
        return false;
    }
    s.errors.clear_for_export(tab_id);
    if !s.is_tab_exporting_any(tab_id) {
        s.export_notice = None;
    }
    enqueue_print_for_tab(s, tab_id, None)
}

pub(crate) fn request_print_active_document(s: &mut State) -> bool {
    let tab_id = s.active_tab().id;
    request_print_for_tab(s, tab_id)
}

fn read_snapshot_markdown(snapshot: &FingerprintSnapshot) -> Option<String> {
    let (bytes, _) = snapshot.write_io(Vec::new()).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn copy_tab_as_markdown(s: &mut State, tab_id: u64, tx: &mut Tx) -> bool {
    let lang = s.appearance.language;
    let markdown = {
        let Some(doc) = s
            .find_tab_any_window_mut(tab_id)
            .and_then(Tab::as_document_mut)
        else {
            return false;
        };
        if doc.mode.uses_source_buffer()
            && let Some(range) = crate::format::selection_range(&doc.edit)
        {
            doc.edit.text[range].to_owned()
        } else if doc.mode.shows_preview()
            && let Some(sel) = doc.selection
            && let Some(clip) =
                crate::selection::extract_preview_selection_clipboard(&doc.blocks, sel)
            && !clip.text().is_empty()
        {
            clip.text().to_owned()
        } else {
            let snapshot = doc.fingerprint_snapshot();
            let Some(md) = read_snapshot_markdown(&snapshot) else {
                return false;
            };
            md
        }
    };
    if markdown.is_empty() {
        return false;
    }
    tx.copy(markdown);
    s.export_notice = Some(ExportNotice::completed(
        strings(lang).copied_as_markdown.to_owned(),
        None,
    ));
    true
}

pub(crate) fn copy_active_as_markdown(s: &mut State, tx: &mut Tx) -> bool {
    let tab_id = s.active_tab().id;
    copy_tab_as_markdown(s, tab_id, tx)
}

pub(crate) fn copy_tab_as_html(s: &mut State, tab_id: u64, tx: &mut Tx) -> bool {
    let lang = s.appearance.language;
    let html = {
        let Some(doc) = s
            .find_tab_any_window_mut(tab_id)
            .and_then(Tab::as_document_mut)
        else {
            return false;
        };
        if doc.mode.uses_source_buffer()
            && let Some(range) = crate::format::selection_range(&doc.edit)
        {
            render_markdown_to_html_fragment_with_lang(&doc.edit.text[range], lang)
        } else if doc.mode.shows_preview()
            && let Some(sel) = doc.selection
            && let Some(clip) =
                crate::selection::extract_preview_selection_clipboard(&doc.blocks, sel)
        {
            if let Some(selected_html) = clip.html().filter(|h| !h.is_empty()) {
                selected_html.to_owned()
            } else if !clip.text().is_empty() {
                render_markdown_to_html_fragment_with_lang(clip.text(), lang)
            } else {
                String::new()
            }
        } else {
            let snapshot = doc.fingerprint_snapshot();
            let Some(md) = read_snapshot_markdown(&snapshot) else {
                return false;
            };
            if md.is_empty() {
                return false;
            }
            render_markdown_to_html_fragment_with_lang(&md, lang)
        }
    };
    if html.is_empty() {
        return false;
    }
    tx.copy(html);
    s.export_notice = Some(ExportNotice::completed(
        strings(lang).copied_as_html.to_owned(),
        None,
    ));
    true
}

pub(crate) fn copy_active_as_html(s: &mut State, tx: &mut Tx) -> bool {
    let tab_id = s.active_tab().id;
    copy_tab_as_html(s, tab_id, tx)
}

pub(crate) fn save_active_document(s: &mut State, tx: &mut Tx) {
    let tab_id = s.active_tab().id;
    let existing_path = s.active_document().and_then(|doc| match &doc.origin {
        DocumentOrigin::File(path) => Some(path.clone()),
        DocumentOrigin::Untitled => None,
    });
    if let Some(path) = existing_path {
        write_document_to_path_for_tab(s, tab_id, path);
    } else if s.active_document().is_some() {
        request_save_as_for_tab(s, tab_id, tx);
    }
}

pub(crate) fn execute_close_action_force(s: &mut State, action: UnsavedConfirmAction, tx: &mut Tx) {
    match action {
        UnsavedConfirmAction::CloseTab(id) => {
            s.close_tab_by_id(&id.to_string());
            s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
        UnsavedConfirmAction::CloseOtherTabs(id) => {
            s.close_other_tabs(&id.to_string());
            s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
        UnsavedConfirmAction::CloseTabsToLeft(id) => {
            s.close_tabs_to_left(&id.to_string());
            s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
        UnsavedConfirmAction::CloseTabsToRight(id) => {
            s.close_tabs_to_right(&id.to_string());
            s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
        UnsavedConfirmAction::CloseWindow => {
            s.clear_overlay_focus(OverlayKind::UnsavedConfirm);
            s.persist_config();
            tx.close_window();
        }
        UnsavedConfirmAction::QuitApp => {
            s.unsaved_confirm = None;
            s.pending_after_save = None;
            s.clear_overlay_focus(OverlayKind::UnsavedConfirm);
            s.persist_config();
            tx.quit();
        }
        UnsavedConfirmAction::RestartForUpdate => {
            s.unsaved_confirm = None;
            s.pending_after_save = None;
            s.clear_overlay_focus(OverlayKind::UnsavedConfirm);
            updater::confirm_restart(s, tx);
        }
        UnsavedConfirmAction::ReloadTab(id) => {
            reload_tab_from_disk_force(s, id, tx);
            s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
        }
    }
}

pub(crate) fn reload_tab_from_disk_force(s: &mut State, tab_id: u64, tx: &mut Tx) -> bool {
    reload_tab_from_disk_force_with_manual(s, tab_id, true, tx)
}

pub(crate) fn reload_tab_from_disk_force_with_manual(
    s: &mut State,
    tab_id: u64,
    manual: bool,
    tx: &mut Tx,
) -> bool {
    let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
        return false;
    };
    let text_scale = s.effective_text_scale();
    let Some((path, expected_mode, expected_edit_rev, start_block_id, generation)) =
        s.tabs[tab_idx].as_document_mut().and_then(|doc| {
            let path = doc.path()?.to_path_buf();
            doc.reload_gen = doc.reload_gen.wrapping_add(1);
            Some((
                path,
                doc.mode,
                doc.edit_rev,
                doc.next_block_id,
                doc.reload_gen,
            ))
        })
    else {
        return false;
    };

    if s.should_use_async_doc_io() {
        s.start_reload_job(tab_id);
        let job = DocumentIoJob::Reload {
            tab_id,
            path,
            expected_mode,
            expected_edit_rev,
            start_block_id,
            text_scale,
            generation,
            manual,
            wake_handle: s.primary_handle.clone(),
        };
        s.doc_io_worker.enqueue(job);
        return true;
    }

    match std::fs::read_to_string(&path) {
        Ok(contents) => {
            let disk_metadata = DiskMetadata::read_path(&path);
            let prepared =
                PreparedReload::from_contents(contents, expected_mode, start_block_id, text_scale)
                    .with_disk_metadata(disk_metadata);
            if let Some(doc) = s.tabs[tab_idx].as_document_mut() {
                let draft_id = doc.recovery_id.clone();
                doc.apply_prepared_reload_for_scale(prepared, text_scale);
                if doc.mode == DocumentMode::Source {
                    doc.flush_source_metadata(true);
                } else if doc.mode == DocumentMode::Split && doc.split_preview_dirty {
                    doc.sync_split_preview_now();
                }
                doc.canonical_path = crate::windows::canonicalize_path(&path);
                if doc.find_replace_open() {
                    doc.scroll_to_current_find_match(tx);
                }
                s.delete_recovery_draft_by_id(&draft_id);
            }
            s.errors.clear_for_path(&path);
            s.mark_session_manifest_dirty();
            true
        }
        Err(e) => {
            s.push_error(AppError::read_file(path, &e, Some(tab_id), true));
            false
        }
    }
}

pub(crate) fn request_conflict_diff_for_tab(s: &mut State, tab_id: u64, tx: &mut Tx) -> bool {
    if s.save_conflict.is_some() {
        return false;
    }
    let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
        return false;
    };
    let Some((path, snapshot)) = s.tabs[tab_idx].as_document_mut().and_then(|doc| {
        let path = doc.path()?.to_path_buf();
        let snapshot = doc.fingerprint_snapshot();
        Some((path, snapshot))
    }) else {
        return false;
    };
    s.capture_overlay_focus(OverlayKind::SaveConflict, tx);
    s.doc_io_worker.enqueue(DocumentIoJob::ComputeConflictDiff {
        tab_id,
        path,
        snapshot,
        wake_handle: s.primary_handle.clone(),
    });
    if s.primary_handle.is_none() {
        tx.wake_after(Duration::from_millis(16));
    }
    true
}

pub(crate) fn request_reload_tab(s: &mut State, tab_id: u64, tx: &mut Tx) -> bool {
    let Some(doc) = s
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .and_then(Tab::as_document)
    else {
        return false;
    };
    if doc.path().is_none() {
        return true;
    }
    if s.is_tab_reloading(tab_id) {
        return true;
    }
    s.reconcile_dirty_flags_for(UnsavedConfirmAction::ReloadTab(tab_id));
    let Some(doc) = s
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .and_then(Tab::as_document)
    else {
        return false;
    };
    if doc.is_dirty() {
        s.open_unsaved_confirm_with_focus(UnsavedConfirmAction::ReloadTab(tab_id), tx);
        return true;
    }
    reload_tab_from_disk_force(s, tab_id, tx);
    true
}

pub(crate) fn request_reload_active_document(s: &mut State, tx: &mut Tx) -> bool {
    let Some(doc) = s.active_document() else {
        return false;
    };
    if doc.path().is_none() {
        return true;
    }
    let tab_id = s.active_tab().id;
    request_reload_tab(s, tab_id, tx)
}

pub(crate) fn continue_pending_save_and_close(
    s: &mut State,
    action: UnsavedConfirmAction,
    tx: &mut Tx,
) {
    let dirty_ids = s.dirty_tabs_for(action);
    let mut waiting_saves = BTreeMap::new();
    let mut first_untitled_id = None;

    for tid in dirty_ids {
        let path = s
            .find_tab_any_window(tid)
            .and_then(Tab::as_document)
            .and_then(OpenDocument::path)
            .map(Path::to_path_buf);
        if let Some(path) = path {
            if let Some(job_id) = enqueue_document_save_for_tab(s, tid, path) {
                waiting_saves.insert(tid, job_id);
            }
        } else if first_untitled_id.is_none() {
            first_untitled_id = Some(tid);
        }
    }

    if !waiting_saves.is_empty() {
        s.pending_after_save = Some(PendingAfterSave {
            action,
            waiting_saves,
            awaiting_save_as: false,
            paused_for_conflict: false,
        });
        return;
    }

    if let Some(first_untitled_id) = first_untitled_id {
        if let Some(win_key) = s.find_window_for_tab(first_untitled_id) {
            s.with_window_slot(&win_key, |s| {
                if let Some(idx) = s.tabs.iter().position(|t| t.id == first_untitled_id) {
                    s.commit_active_document_block();
                    s.active = idx;
                    s.sync_active_document_text_scale();
                }
            });
        }
        s.pending_after_save = Some(PendingAfterSave {
            action,
            waiting_saves: BTreeMap::new(),
            awaiting_save_as: true,
            paused_for_conflict: false,
        });
        request_save_as_for_tab(s, first_untitled_id, tx);
    } else {
        execute_close_action_force(s, action, tx);
    }
}

pub(crate) fn handle_close_request(s: &mut State, tx: &mut Tx) -> CloseResponse {
    s.reconcile_dirty_flags_for(UnsavedConfirmAction::CloseWindow);
    if s.has_unsaved_documents() {
        s.open_unsaved_confirm_with_focus(UnsavedConfirmAction::CloseWindow, tx);
        CloseResponse::Defer
    } else {
        s.persist_config();
        CloseResponse::Close
    }
}

pub(crate) fn handle_quit_request(s: &mut State, tx: &mut Tx) -> QuitResponse {
    s.reconcile_all_dirty_flags();
    if !s.dirty_tabs_for(UnsavedConfirmAction::QuitApp).is_empty() {
        let current_key = s.loaded_window.clone();
        if s.is_window_open(&current_key) {
            s.open_unsaved_confirm_with_focus(UnsavedConfirmAction::QuitApp, tx);
        } else {
            let target = s.most_recent_open_window().unwrap_or(current_key);
            let tx_ref: &Tx = tx;
            s.with_window_slot(&target, |s| {
                s.open_unsaved_confirm_with_focus(UnsavedConfirmAction::QuitApp, tx_ref);
            });
            s.note_window_focus(&target);
            tx.focus_window(target);
        }
        QuitResponse::Defer
    } else {
        s.persist_config();
        QuitResponse::Quit
    }
}

pub(crate) fn handle_window_placement(
    s: &mut State,
    placement: WindowPlacement,
    tx: &mut Tx,
) -> bool {
    s.record_window_placement(placement, tx);
    false
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn handle_window_geometry(s: &mut State, geometry: WindowGeometry, tx: &mut Tx) -> bool {
    s.record_window_geometry_sample(
        geometry.physical_size,
        geometry.scale_factor,
        geometry.maximized,
        geometry.full_screen,
        tx,
    );
    false
}

pub(crate) fn poll_app(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.poll_window_config_save(now);
    let config_write_changed = s.apply_completed_config_writes();
    if s.primary_handle.is_none() && s.config_writer.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let doc_io_changed = s.apply_completed_document_io(tx);
    if s.primary_handle.is_none() && s.doc_io_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let startup_restore_changed = s.apply_completed_startup_restore(tx);
    if s.primary_handle.is_none() && s.startup_restore_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let doc_save_changed = s.apply_completed_document_saves(tx);
    if s.primary_handle.is_none() && s.doc_save_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let export_changed = s.apply_completed_exports(tx);
    if s.primary_handle.is_none() && s.export_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let image_save_changed = s.apply_completed_image_saves();
    if s.primary_handle.is_none() && s.image_save_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let image_load_changed = s.apply_completed_image_loads();
    if s.primary_handle.is_none() && s.image_loader.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let mermaid_render_changed = s.apply_completed_mermaid_renders();
    if s.primary_handle.is_none() && s.mermaid_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let spellcheck_changed = s.poll_spellcheck(now, tx);
    let folder_scan_changed = s.apply_completed_folder_scans();
    if s.primary_handle.is_none() && s.folder_scan_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let file_tree_op_changed = s.apply_completed_file_tree_ops();
    if s.primary_handle.is_none() && s.file_tree_op_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let workspace_search_changed = s.poll_workspace_search(now, tx);
    let link_index_changed = s.apply_completed_link_index();
    if s.primary_handle.is_none() && s.link_index_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let link_rewrite_changed = s.apply_completed_link_rewrites(tx);
    if s.primary_handle.is_none() && s.link_rewrite_worker.has_pending_or_in_flight() {
        tx.wake_after(Duration::from_millis(16));
    }
    let watcher_changed = s.apply_file_watcher_events(tx);
    if s.primary_handle.is_none() && s.file_watcher.has_pending() {
        tx.wake_after(Duration::from_millis(16));
    }
    let dirty_changed = s.poll_dirty_reconciles(now, tx);
    let saved_badges_changed = s.poll_saved_tab_badges(now, tx);
    let auto_save_changed = s.poll_auto_save_and_recovery(now, tx);
    let mermaid_changed = s.poll_mermaid_preview_debounces(now);
    let math_changed = s.poll_math_preview_debounces(now);
    let source_metadata_changed = s.poll_source_metadata_debounces(now);
    let split_preview_changed = s.poll_split_preview_debounces(now, tx);
    s.poll_stale_tab_tear();
    let default_editor_changed = s.poll_default_editor(tx);
    let updater_changed = updater::poll_updater(s, now, tx);
    s.sync_typewriter_scroll(tx);
    tx.set_title(s.window_title());
    config_write_changed
        || doc_io_changed
        || startup_restore_changed
        || doc_save_changed
        || export_changed
        || image_save_changed
        || image_load_changed
        || mermaid_render_changed
        || spellcheck_changed
        || folder_scan_changed
        || file_tree_op_changed
        || workspace_search_changed
        || link_index_changed
        || link_rewrite_changed
        || watcher_changed
        || dirty_changed
        || saved_badges_changed
        || auto_save_changed
        || mermaid_changed
        || math_changed
        || source_metadata_changed
        || split_preview_changed
        || default_editor_changed
        || updater_changed
}

fn canonicalize_or_parent(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Some(canon);
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let name = path.file_name()?;
    let parent_canon = std::fs::canonicalize(parent).ok()?;
    Some(parent_canon.join(name))
}

/// Upper bound on workspace directories registered with the OS file watcher
/// to stay within OS inotify/watch limits.
const MAX_WATCHED_WORKSPACE_DIRS: usize = 256;

/// Coalesce watcher batches affecting more than this many Markdown files in a
/// single workspace into a full link-index rescan.
const WATCHER_LINK_INDEX_BULK_THRESHOLD: usize = 16;

fn workspace_contains_path(
    tree: &FolderTreeState,
    path: &Path,
    path_canonical: Option<&Path>,
) -> bool {
    let Some(root) = tree.root.as_deref() else {
        return false;
    };
    let root_canon = tree
        .link_index
        .root_canonical
        .as_deref()
        .or(tree.root_canonical.as_deref());
    if path_matches_or_descends(path, root) {
        return true;
    }
    if let Some(rc) = root_canon
        && path_matches_or_descends(path, rc)
    {
        return true;
    }
    if let Some(pc) = path_canonical {
        if path_matches_or_descends(pc, root) {
            return true;
        }
        if let Some(rc) = root_canon
            && path_matches_or_descends(pc, rc)
        {
            return true;
        }
    }
    false
}

fn relative_has_hidden_component(rel: &Path) -> bool {
    rel.components().any(|comp| {
        matches!(comp, std::path::Component::Normal(name)
            if name.to_str().is_some_and(crate::folder_tree::is_hidden_name))
    })
}

fn is_hidden_under_workspace(
    tree: &FolderTreeState,
    path: &Path,
    path_canonical: Option<&Path>,
) -> bool {
    let Some(root) = tree.root.as_deref() else {
        return false;
    };
    let root_canon = tree
        .link_index
        .root_canonical
        .as_deref()
        .or(tree.root_canonical.as_deref());
    if let Ok(rel) = path.strip_prefix(root) {
        return relative_has_hidden_component(rel);
    }
    if let Some(rc) = root_canon
        && let Ok(rel) = path.strip_prefix(rc)
    {
        return relative_has_hidden_component(rel);
    }
    if let Some(pc) = path_canonical {
        if let Ok(rel) = pc.strip_prefix(root) {
            return relative_has_hidden_component(rel);
        }
        if let Some(rc) = root_canon
            && let Ok(rel) = pc.strip_prefix(rc)
        {
            return relative_has_hidden_component(rel);
        }
    }
    false
}

enum WatcherLinkAction {
    FullScan,
    RefreshFiles(Vec<(PathBuf, Option<PathBuf>)>),
}

fn classify_watcher_events_for_link_index(
    tree: &FolderTreeState,
    events: &[WatcherEvent],
    internal_paths: &[PathBuf],
) -> Option<WatcherLinkAction> {
    tree.root.as_deref()?;
    let mut md_files: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for event in events {
        let p = event.path.as_path();
        let p_canon = event.canonical_path.as_deref().filter(|pc| *pc != p);
        if !workspace_contains_path(tree, p, p_canon) {
            continue;
        }
        if is_mdx_temp_file(p) || p_canon.is_some_and(is_mdx_temp_file) {
            continue;
        }
        if internal_paths.iter().any(|internal| {
            p == internal.as_path() || p_canon.is_some_and(|pc| pc == internal.as_path())
        }) {
            continue;
        }
        if is_hidden_under_workspace(tree, p, p_canon) {
            continue;
        }
        if event.is_dir {
            return Some(WatcherLinkAction::FullScan);
        }
        if is_markdown_file(p) || p_canon.is_some_and(is_markdown_file) {
            md_files.push((event.path.clone(), event.canonical_path.clone()));
            if md_files.len() > WATCHER_LINK_INDEX_BULK_THRESHOLD {
                return Some(WatcherLinkAction::FullScan);
            }
        } else if !event.exists {
            let deleted_indexed_subtree = tree.link_index.notes.iter().any(|n| {
                path_matches_or_descends(&n.path, p)
                    || path_matches_or_descends(&n.canonical_path, p)
                    || p_canon.is_some_and(|pc| {
                        path_matches_or_descends(&n.path, pc)
                            || path_matches_or_descends(&n.canonical_path, pc)
                    })
            });
            if deleted_indexed_subtree {
                return Some(WatcherLinkAction::FullScan);
            }
        }
    }
    if md_files.is_empty() {
        None
    } else {
        Some(WatcherLinkAction::RefreshFiles(md_files))
    }
}

fn is_mdx_temp_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            (name.starts_with(".mdx-save-")
                || name.starts_with(".mdx-cfg-")
                || name.starts_with(".mdx-session-")
                || name.starts_with(".mdx-recovery-"))
                && name.ends_with(".tmp")
        })
}

fn folder_dir_needs_refresh(
    tree: &FolderTreeState,
    dir: &Path,
    dir_canon: Option<&Path>,
    events: &[WatcherEvent],
    internal_paths: &[PathBuf],
) -> bool {
    let loaded = tree.loaded_dir(dir);
    let dir_canon = dir_canon.filter(|dc| *dc != dir);
    for event in events {
        let p = event.path.as_path();
        let p_canon = event.canonical_path.as_deref().filter(|pc| *pc != p);
        let is_dir_self = p == dir
            || dir_canon.is_some_and(|dc| p == dc)
            || p_canon.is_some_and(|pc| pc == dir || dir_canon.is_some_and(|dc| pc == dc));
        if is_dir_self {
            if event.needs_rescan || !event.exists || !event.is_dir || loaded.is_none() {
                return true;
            }
            continue;
        }
        let p_parent = p.parent();
        let raw_is_child =
            p_parent == Some(dir) || dir_canon.is_some_and(|dc| p_parent == Some(dc));
        if !raw_is_child {
            let canon_is_child = p_canon.and_then(Path::parent).is_some_and(|pc_parent| {
                pc_parent == dir || dir_canon.is_some_and(|dc| pc_parent == dc)
            });
            if !canon_is_child {
                continue;
            }
        }
        if is_mdx_temp_file(p) || p_canon.is_some_and(is_mdx_temp_file) {
            continue;
        }
        if internal_paths.iter().any(|internal| {
            p == internal.as_path() || p_canon.is_some_and(|pc| pc == internal.as_path())
        }) {
            continue;
        }
        let Some(loaded) = loaded else {
            return true;
        };
        let file_name = if raw_is_child {
            p.file_name()
        } else {
            p_canon.and_then(Path::file_name)
        };
        let existing = file_name.and_then(|name| loaded.find_by_file_name(name));
        match (existing, event.exists) {
            // New entry appeared on disk that is not in the cached listing.
            (None, true) => return true,
            // Transient file created and already removed/renamed before debounce flushed.
            (None, false) => {}
            // Previously listed entry was removed or renamed away.
            (Some(_), false) => return true,
            // Existing entry still exists: only rescan if its file/dir kind changed.
            (Some(entry), true) => {
                if event.is_dir != entry.is_dir {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod watcher_tests {
    use super::*;
    use crate::folder_tree::DirEntry;
    use std::time::Instant;

    fn make_entry(dir: &Path, name: &str, is_dir: bool) -> DirEntry {
        let path = dir.join(name);
        DirEntry {
            name: name.to_owned(),
            path,
            canonical_path: None,
            is_dir,
            is_hidden: name.starts_with('.'),
            is_markdown: !is_dir && crate::folder_tree::is_markdown_file(Path::new(name)),
            is_symlink_cycle: false,
        }
    }

    #[test]
    fn folder_dir_needs_refresh_uses_pre_probed_metadata_without_disk_probes() {
        // Use a synthetic path that does not exist on disk to guarantee
        // folder_dir_needs_refresh relies solely on pre-probed WatcherEvent fields.
        let dir = PathBuf::from("/nonexistent-mdx-virtual-root/workspace");
        let mut tree = FolderTreeState::default();
        tree.set_root(dir.clone(), true);
        let entries = vec![
            make_entry(&dir, "existing.md", false),
            make_entry(&dir, "sub", true),
        ];
        assert!(tree.apply_scan_result(dir.clone(), None, tree.scan_gen, Ok(entries)));

        // 1. Newly added file -> needs refresh.
        let added = vec![WatcherEvent {
            path: dir.join("added.md"),
            canonical_path: None,
            exists: true,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(folder_dir_needs_refresh(&tree, &dir, None, &added, &[]));

        // 2. Removed previously-listed file -> needs refresh.
        let removed = vec![WatcherEvent {
            path: dir.join("existing.md"),
            canonical_path: None,
            exists: false,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(folder_dir_needs_refresh(&tree, &dir, None, &removed, &[]));

        // 3. Transient file that vanished before debounce flushed -> no refresh.
        let transient = vec![WatcherEvent {
            path: dir.join("transient.tmp"),
            canonical_path: None,
            exists: false,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(!folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &transient,
            &[]
        ));

        // 4. Existing file modified in place (same kind) -> no refresh.
        let modified = vec![WatcherEvent {
            path: dir.join("existing.md"),
            canonical_path: None,
            exists: true,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(!folder_dir_needs_refresh(&tree, &dir, None, &modified, &[]));

        // 5. File-to-directory kind transition -> needs refresh.
        let file_to_dir = vec![WatcherEvent {
            path: dir.join("existing.md"),
            canonical_path: None,
            exists: true,
            is_dir: true,
            needs_rescan: false,
        }];
        assert!(folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &file_to_dir,
            &[]
        ));

        // 6. Directory-to-file kind transition -> needs refresh.
        let dir_to_file = vec![WatcherEvent {
            path: dir.join("sub"),
            canonical_path: None,
            exists: true,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &dir_to_file,
            &[]
        ));

        // 7. Temp files and internal config/session paths are ignored.
        let temp_and_internal = vec![
            WatcherEvent {
                path: dir.join(".mdx-save-123.tmp"),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            },
            WatcherEvent {
                path: dir.join("config.json"),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            },
        ];
        assert!(!folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &temp_and_internal,
            &[dir.join("config.json")]
        ));

        // 8. Directory-self metadata event on a loaded folder -> no refresh unless rescan or missing.
        let dir_self_meta = vec![WatcherEvent {
            path: dir.clone(),
            canonical_path: None,
            exists: true,
            is_dir: true,
            needs_rescan: false,
        }];
        assert!(!folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &dir_self_meta,
            &[]
        ));

        let dir_self_rescan = vec![WatcherEvent {
            path: dir.clone(),
            canonical_path: None,
            exists: true,
            is_dir: true,
            needs_rescan: true,
        }];
        assert!(folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &dir_self_rescan,
            &[]
        ));

        let dir_self_missing = vec![WatcherEvent {
            path: dir.clone(),
            canonical_path: None,
            exists: false,
            is_dir: false,
            needs_rescan: false,
        }];
        assert!(folder_dir_needs_refresh(
            &tree,
            &dir,
            None,
            &dir_self_missing,
            &[]
        ));
    }

    #[test]
    fn watcher_ui_handlers_perform_zero_canonicalizations_on_ui_thread() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        let doc_path = dir.path().join("doc.md");
        std::fs::write(&doc_path, "# Doc\n").expect("write doc");

        let mut state = State::default();
        state.apply_loaded_config(cfg_path, settings::ConfigLoadOutcome::Missing, None);
        state.open_folder(dir.path());
        state.folder_scan_worker.flush();
        let _ = state.apply_completed_folder_scans();
        load_file(&mut state, &doc_path);
        state.sidebar_open = true;
        state.sidebar_mode = SidebarMode::Files;

        let event = crate::file_watcher::probe_watcher_event(doc_path.clone());
        let before = crate::windows::canonicalize_count_on_current_thread();
        let mut tx = Tx::default();

        state.reconcile_file_watcher();
        assert!(state.check_document_freshness_for_paths(std::slice::from_ref(&event), &mut tx));

        state.file_watcher.push_completed_for_test([event]);
        assert!(state.apply_file_watcher_events(&mut tx));

        let after = crate::windows::canonicalize_count_on_current_thread();
        assert_eq!(
            after - before,
            0,
            "reconcile_file_watcher, check_document_freshness_for_paths, and apply_file_watcher_events must perform zero UI-thread canonicalizations"
        );
    }

    #[test]
    fn check_document_freshness_matches_direct_parent_and_symlink_aliases() {
        let dir = PathBuf::from("/virtual/docs");
        let canon_dir = PathBuf::from("/virtual/real-docs");
        let raw_doc = dir.join("alias.md");
        let canon_doc = canon_dir.join("real.md");

        let mut state = State::default();
        let doc = OpenDocument::file_with_canonical_path(
            "# Hi\n".to_owned(),
            raw_doc.clone(),
            Some(canon_doc.clone()),
            1.0,
        );
        state.tabs = vec![Tab::document(1, doc)];
        state.active = 0;

        let mut tx = Tx::default();
        // Direct raw path match.
        assert!(state.check_document_freshness_for_paths(
            &[WatcherEvent {
                path: raw_doc.clone(),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            }],
            &mut tx
        ));
        // Direct canonical path match.
        assert!(state.check_document_freshness_for_paths(
            &[WatcherEvent {
                path: canon_doc.clone(),
                canonical_path: Some(canon_doc.clone()),
                exists: true,
                is_dir: false,
                needs_rescan: false,
            }],
            &mut tx
        ));
        // Parent directory match (canonical parent).
        assert!(state.check_document_freshness_for_paths(
            &[WatcherEvent {
                path: canon_dir.clone(),
                canonical_path: Some(canon_dir.clone()),
                exists: true,
                is_dir: true,
                needs_rescan: false,
            }],
            &mut tx
        ));
        // Unrelated file does not match.
        assert!(!state.check_document_freshness_for_paths(
            &[WatcherEvent {
                path: dir.join("other.md"),
                canonical_path: Some(canon_dir.join("other.md")),
                exists: true,
                is_dir: false,
                needs_rescan: false,
            }],
            &mut tx
        ));
    }

    #[test]
    fn benchmark_watcher_500_path_burst_ui_thread_latency() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let sub1 = root.join("sub1");
        let sub2 = root.join("sub2");
        std::fs::create_dir(&sub1).expect("create sub1");
        std::fs::create_dir(&sub2).expect("create sub2");

        let mut root_entries = vec![
            make_entry(&root, "sub1", true),
            make_entry(&root, "sub2", true),
        ];
        let mut sub1_entries = Vec::with_capacity(250);
        let mut sub2_entries = Vec::with_capacity(250);
        let mut events = Vec::with_capacity(500);

        for i in 0..250 {
            let name1 = format!("file_{i:03}.md");
            let p1 = sub1.join(&name1);
            std::fs::write(&p1, "# doc\n").expect("write sub1 file");
            sub1_entries.push(make_entry(&sub1, &name1, false));
            events.push(crate::file_watcher::probe_watcher_event(p1));

            let name2 = format!("note_{i:03}.md");
            let p2 = sub2.join(&name2);
            std::fs::write(&p2, "# note\n").expect("write sub2 file");
            sub2_entries.push(make_entry(&sub2, &name2, false));
            events.push(crate::file_watcher::probe_watcher_event(p2));
        }
        root_entries.push(make_entry(&root, "README.md", false));
        let readme_path = root.join("README.md");
        std::fs::write(&readme_path, "# Root\n").expect("write readme");

        let mut state = State::default();
        state.apply_loaded_config(
            root.join("config.json"),
            settings::ConfigLoadOutcome::Missing,
            None,
        );
        state.sidebar_open = true;
        state.sidebar_mode = SidebarMode::Files;
        state.folder_tree.set_root(root.clone(), true);
        let scan_gen = state.folder_tree.scan_gen;
        let root_canon = std::fs::canonicalize(&root).ok();
        assert!(state.folder_tree.apply_scan_result(
            root.clone(),
            root_canon,
            scan_gen,
            Ok(root_entries)
        ));
        state.folder_tree.expanded.insert(sub1.clone());
        state.folder_tree.expanded.insert(sub2.clone());
        assert!(state.folder_tree.apply_scan_result(
            sub1.clone(),
            std::fs::canonicalize(&sub1).ok(),
            scan_gen,
            Ok(sub1_entries)
        ));
        assert!(state.folder_tree.apply_scan_result(
            sub2.clone(),
            std::fs::canonicalize(&sub2).ok(),
            scan_gen,
            Ok(sub2_entries)
        ));

        // Open 10 tabs.
        state.tabs.clear();
        for i in 0..10u64 {
            let p = sub1.join(format!("file_{i:03}.md"));
            let canon = std::fs::canonicalize(&p).ok();
            let doc = OpenDocument::file_with_canonical_path("# doc\n".to_owned(), p, canon, 1.0);
            state.tabs.push(Tab::document(i + 1, doc));
        }
        state.active = 0;

        // Warm up doc_io_worker so we measure steady-state UI-thread handler latency
        // rather than one-time background thread creation.
        let mut tx = Tx::default();
        let warmup = crate::file_watcher::probe_watcher_event(sub1.join("file_000.md"));
        state.file_watcher.push_completed_for_test([warmup]);
        let _ = state.apply_file_watcher_events(&mut tx);
        state.doc_io_worker.flush();
        let _ = state.apply_completed_document_io(&mut tx);

        // Baseline: simulate pre-change UI-thread work (per-path canonicalize, internal path
        // canonicalize, O(P * E) linear entry scan, and per-child symlink_metadata).
        let raw_paths: Vec<PathBuf> = events.iter().map(|e| e.path.clone()).collect();
        let cfg_path = root.join("config.json");
        let baseline_start = Instant::now();
        {
            let _changed_canonicals: Vec<Option<PathBuf>> = raw_paths
                .iter()
                .map(|p| std::fs::canonicalize(p).ok())
                .collect();
            let mut internal_paths = Vec::new();
            for p in [
                cfg_path.clone(),
                session::session_manifest_path(&cfg_path),
                session::recovery_dir_path(&cfg_path),
            ] {
                if let Ok(canon) = std::fs::canonicalize(&p)
                    && canon != p
                {
                    internal_paths.push(canon);
                }
                internal_paths.push(p);
            }
            for dir in [&root, &sub1, &sub2] {
                let loaded = state.folder_tree.loaded_dir(dir).expect("loaded dir");
                for p in &raw_paths {
                    if p.parent() != Some(dir.as_path()) {
                        continue;
                    }
                    let existing = p.file_name().and_then(|name| {
                        loaded
                            .entries
                            .iter()
                            .find(|entry| entry.path.file_name() == Some(name))
                    });
                    if let (Some(entry), Ok(sym_meta)) = (existing, std::fs::symlink_metadata(p)) {
                        let _ = sym_meta.is_dir() != entry.is_dir;
                    }
                }
            }
        }
        let baseline_elapsed = baseline_start.elapsed();

        let before_canon = crate::windows::canonicalize_count_on_current_thread();
        state.file_watcher.push_completed_for_test(events);

        let start = Instant::now();
        let changed = state.apply_file_watcher_events(&mut tx);
        let elapsed = start.elapsed();

        assert!(changed);
        assert_eq!(
            crate::windows::canonicalize_count_on_current_thread() - before_canon,
            0
        );
        eprintln!(
            "[bench] 500-path burst (2 expanded dirs, 10 tabs): before={:?}, after={:?}, speedup={:.1}x",
            baseline_elapsed,
            elapsed,
            baseline_elapsed.as_secs_f64() / elapsed.as_secs_f64().max(1e-9)
        );
    }

    fn flush_link_index(state: &mut State) {
        state.link_index_worker.flush();
        let _ = state.apply_completed_link_index();
    }

    fn flush_file_tree_ops(state: &mut State) {
        state.file_tree_op_worker.flush();
        let _ = state.apply_completed_file_tree_ops();
    }

    #[test]
    fn crud_operations_update_workspace_link_index_and_backlinks_across_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).expect("create sub");
        let target = root.join("Target.md");
        let existing = sub.join("Existing.md");
        std::fs::write(&target, "# Target\n").expect("write target");
        std::fs::write(&existing, "Links to [[Target]]\n").expect("write existing");

        let mut state = State::default();
        state.open_folder(&root);
        state.folder_scan_worker.flush();
        let _ = state.apply_completed_folder_scans();
        flush_link_index(&mut state);

        // Open a second window sharing the same workspace root.
        let win2_key = "win-2".to_owned();
        state.window_meta.insert(
            win2_key.clone(),
            WindowMeta {
                open: true,
                ..WindowMeta::default()
            },
        );
        let tab2_id = state.alloc_tab_id();
        let mut slot2 = crate::windows::WindowSlot::empty_with_tab(tab2_id);
        slot2.folder_tree.set_root(root.clone(), true);
        state.other_windows.insert(win2_key.clone(), slot2);
        state.with_window_slot(&win2_key, |s| {
            s.enqueue_link_index_full_scan();
        });
        flush_link_index(&mut state);

        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        assert_eq!(state.folder_tree.link_index.notes.len(), 2);
        assert_eq!(
            state.other_windows[&win2_key]
                .folder_tree
                .link_index
                .notes
                .len(),
            2
        );

        let mut tx = Tx::default();

        // 1. Inline file creation updates link index in both windows.
        state.start_inline_create_file(root.clone(), "trigger".to_owned(), &mut tx);
        state.file_tree_inline_edit.as_mut().unwrap().edit.text = "Created.md".to_owned();
        assert!(state.commit_file_tree_inline_edit(&mut tx));
        flush_link_index(&mut state);
        let created_path = root.join("Created.md");
        assert!(
            state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == created_path)
        );
        assert!(
            state.other_windows[&win2_key]
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == created_path)
        );

        // Write a backlink into Created.md and rename it inline.
        std::fs::write(&created_path, "See [[Target]]\n").expect("write link");
        state.start_inline_rename(created_path.clone(), false, "trigger".to_owned(), &mut tx);
        state.file_tree_inline_edit.as_mut().unwrap().edit.text = "Renamed.md".to_owned();
        assert!(state.commit_file_tree_inline_edit(&mut tx));
        flush_link_index(&mut state);
        let renamed_path = root.join("Renamed.md");
        assert!(
            !state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == created_path),
            "old file name must be removed on inline rename"
        );
        assert!(
            state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == renamed_path),
            "new file name must be indexed on inline rename"
        );
        assert_eq!(
            state
                .folder_tree
                .link_index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            2
        );

        // 2. Inline folder rename triggers full rescan and updates notes & backlinks.
        state.start_inline_rename(sub.clone(), true, "trigger".to_owned(), &mut tx);
        state.file_tree_inline_edit.as_mut().unwrap().edit.text = "sub_renamed".to_owned();
        assert!(state.commit_file_tree_inline_edit(&mut tx));
        flush_link_index(&mut state);
        let renamed_sub = root.join("sub_renamed");
        let moved_existing = renamed_sub.join("Existing.md");
        assert!(
            !state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == existing)
        );
        assert!(
            state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == moved_existing)
        );
        assert_eq!(
            state
                .folder_tree
                .link_index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            2
        );

        // 3. Duplicate file updates link index.
        state.request_duplicate_entry(renamed_path.clone(), None, &mut tx);
        flush_file_tree_ops(&mut state);
        flush_link_index(&mut state);
        let dup_file = root.join("Renamed-copy.md");
        assert!(
            state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_file),
            "duplicated Markdown file must be indexed"
        );
        assert_eq!(
            state
                .folder_tree
                .link_index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            3
        );

        // 4. Duplicate folder triggers full rescan and indexes duplicated notes.
        state.request_duplicate_entry(renamed_sub.clone(), None, &mut tx);
        flush_file_tree_ops(&mut state);
        flush_link_index(&mut state);
        let dup_sub = root.join("sub_renamed-copy");
        let dup_sub_note = dup_sub.join("Existing.md");
        assert!(
            state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_sub_note),
            "notes inside duplicated folder must be indexed"
        );
        assert_eq!(
            state
                .folder_tree
                .link_index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            4
        );

        // 5. Delete single file prunes across all windows sharing the workspace root.
        let dup_file_canon = std::fs::canonicalize(&dup_file).ok();
        state
            .file_tree_op_worker
            .enqueue(crate::folder_tree::FileTreeOpJob {
                window_key: state.loaded_window.clone(),
                request: crate::folder_tree::FileTreeOpRequest::PermanentDelete {
                    root: root.clone(),
                    root_canonical: state.folder_tree.root_canonical.clone(),
                    path: dup_file.clone(),
                    canonical: dup_file_canon,
                },
                wake_handle: None,
            });
        flush_file_tree_ops(&mut state);
        assert!(
            !state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_file)
        );
        assert!(
            !state.other_windows[&win2_key]
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_file)
        );

        // 6. Delete folder prunes entire directory subtree across all windows.
        let dup_sub_canon = std::fs::canonicalize(&dup_sub).ok();
        state
            .file_tree_op_worker
            .enqueue(crate::folder_tree::FileTreeOpJob {
                window_key: state.loaded_window.clone(),
                request: crate::folder_tree::FileTreeOpRequest::PermanentDelete {
                    root: root.clone(),
                    root_canonical: state.folder_tree.root_canonical.clone(),
                    path: dup_sub.clone(),
                    canonical: dup_sub_canon,
                },
                wake_handle: None,
            });
        flush_file_tree_ops(&mut state);
        assert!(
            !state
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_sub_note)
        );
        assert!(
            !state.other_windows[&win2_key]
                .folder_tree
                .link_index
                .notes
                .iter()
                .any(|n| n.path == dup_sub_note)
        );
        flush_link_index(&mut state);
        assert_eq!(
            state
                .folder_tree
                .link_index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            2
        );
    }

    #[test]
    fn external_watcher_events_update_link_index_in_backlinks_outline_and_search_modes() {
        for mode in [
            SidebarMode::Backlinks,
            SidebarMode::Outline,
            SidebarMode::Search,
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let target = root.join("Target.md");
            std::fs::write(&target, "# Target\n").expect("write target");

            let mut state = State::default();
            state.open_folder(&root);
            state.folder_scan_worker.flush();
            let _ = state.apply_completed_folder_scans();
            flush_link_index(&mut state);

            state.sidebar_open = true;
            state.sidebar_mode = mode;
            state.reconcile_file_watcher();
            assert!(
                state
                    .file_watcher
                    .wait_synced(std::time::Duration::from_secs(3))
            );
            let root_canon = crate::windows::canonicalize_path(&root).unwrap();
            let watched = state.file_watcher.watched_dirs();
            assert!(
                watched.contains(&root) || watched.contains(&root_canon),
                "workspace root should be watched in {mode:?} mode"
            );

            let folder_jobs_before = state.folder_scan_worker.jobs_completed();
            let target_canon = crate::windows::canonicalize_path(&target).unwrap();
            let mut tx = Tx::default();

            // External create
            let ext = root.join("External.md");
            std::fs::write(&ext, "No links yet\n").expect("create external");
            let ev = crate::file_watcher::probe_watcher_event(ext.clone());
            state.file_watcher.push_completed_for_test([ev]);
            assert!(state.apply_file_watcher_events(&mut tx));
            flush_link_index(&mut state);
            assert!(
                state
                    .folder_tree
                    .link_index
                    .notes
                    .iter()
                    .any(|n| n.path == ext),
                "external create must update link index in {mode:?} mode"
            );

            // External modify (adds backlink to Target)
            std::fs::write(&ext, "Now links to [[Target]]\n").expect("modify external");
            let ev = crate::file_watcher::probe_watcher_event(ext.clone());
            state.file_watcher.push_completed_for_test([ev]);
            assert!(state.apply_file_watcher_events(&mut tx));
            flush_link_index(&mut state);
            assert_eq!(
                state
                    .folder_tree
                    .link_index
                    .backlinks_for(Some(&target), Some(&target_canon))
                    .len(),
                1,
                "external modify must update backlinks in {mode:?} mode"
            );

            // External rename
            let renamed = root.join("ExternalRenamed.md");
            std::fs::rename(&ext, &renamed).expect("rename external");
            let ev_old = crate::file_watcher::probe_watcher_event(ext.clone());
            let ev_new = crate::file_watcher::probe_watcher_event(renamed.clone());
            state.file_watcher.push_completed_for_test([ev_old, ev_new]);
            assert!(state.apply_file_watcher_events(&mut tx));
            flush_link_index(&mut state);
            assert!(
                !state
                    .folder_tree
                    .link_index
                    .notes
                    .iter()
                    .any(|n| n.path == ext),
                "old path must be removed on external rename in {mode:?} mode"
            );
            assert!(
                state
                    .folder_tree
                    .link_index
                    .notes
                    .iter()
                    .any(|n| n.path == renamed),
                "new path must be added on external rename in {mode:?} mode"
            );
            assert_eq!(
                state
                    .folder_tree
                    .link_index
                    .backlinks_for(Some(&target), Some(&target_canon))
                    .len(),
                1
            );

            // External delete
            std::fs::remove_file(&renamed).expect("delete external");
            let ev_del = crate::file_watcher::probe_watcher_event(renamed.clone());
            state.file_watcher.push_completed_for_test([ev_del]);
            assert!(state.apply_file_watcher_events(&mut tx));
            flush_link_index(&mut state);
            assert!(
                !state
                    .folder_tree
                    .link_index
                    .notes
                    .iter()
                    .any(|n| n.path == renamed),
                "deleted file must be removed in {mode:?} mode"
            );
            assert!(
                state
                    .folder_tree
                    .link_index
                    .backlinks_for(Some(&target), Some(&target_canon))
                    .is_empty(),
                "backlinks must clear after external delete in {mode:?} mode"
            );

            // Folder tree UI rescans must remain gated on SidebarMode::Files.
            state.folder_scan_worker.flush();
            assert_eq!(
                state.folder_scan_worker.jobs_completed(),
                folder_jobs_before,
                "folder tree UI scans must not run when sidebar_mode is {mode:?}"
            );
        }
    }

    #[test]
    fn watcher_classification_coalesces_bulk_and_dir_events_and_ignores_hidden_or_temp() {
        let root = PathBuf::from("/virtual/ws");
        let mut tree = FolderTreeState::default();
        tree.set_root(root.clone(), true);

        // Hidden and temp files are ignored.
        let ignored = vec![
            WatcherEvent {
                path: root.join(".git/COMMIT_EDITMSG.md"),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            },
            WatcherEvent {
                path: root.join(".mdx-save-123.tmp"),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            },
            WatcherEvent {
                path: root.join("notes.txt"),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            },
        ];
        assert!(classify_watcher_events_for_link_index(&tree, &ignored, &[]).is_none());

        // Directory event triggers full scan.
        let dir_event = vec![WatcherEvent {
            path: root.join("sub"),
            canonical_path: None,
            exists: true,
            is_dir: true,
            needs_rescan: false,
        }];
        assert!(matches!(
            classify_watcher_events_for_link_index(&tree, &dir_event, &[]),
            Some(WatcherLinkAction::FullScan)
        ));

        // Bulk Markdown events (> WATCHER_LINK_INDEX_BULK_THRESHOLD) coalesce to full scan.
        let bulk: Vec<WatcherEvent> = (0..=WATCHER_LINK_INDEX_BULK_THRESHOLD)
            .map(|i| WatcherEvent {
                path: root.join(format!("note_{i}.md")),
                canonical_path: None,
                exists: true,
                is_dir: false,
                needs_rescan: false,
            })
            .collect();
        assert!(matches!(
            classify_watcher_events_for_link_index(&tree, &bulk, &[]),
            Some(WatcherLinkAction::FullScan)
        ));
    }
}
