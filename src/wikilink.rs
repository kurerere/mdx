use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use pulldown_cmark::{Event, LinkType, Parser, Tag};
use rune::{Align, El, ScrollSpec, Side, Tx, col, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::State;
use crate::document::DocumentMode;
use crate::folder_tree::{is_markdown_file, scan_recursive_files};
use crate::i18n::strings;
use crate::rich_md::markdown_options;
use crate::worker::{SingleThreadWorker, WorkerPolicy};

pub(crate) const MAX_LINK_INDEX_FILES: usize = 5_000;
pub(crate) const MAX_LINK_INDEX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SNIPPET_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceNote {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: PathBuf,
    pub(crate) relative_path: String,
    pub(crate) stem: String,
    pub(crate) relative_stem: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutgoingLink {
    pub(crate) raw_target: String,
    pub(crate) is_wikilink: bool,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BacklinkEntry {
    pub(crate) source_path: PathBuf,
    pub(crate) source_name: String,
    pub(crate) source_relative: String,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WorkspaceLinkIndex {
    pub(crate) root: Option<PathBuf>,
    pub(crate) root_canonical: Option<PathBuf>,
    pub(crate) index_gen: u64,
    pub(crate) loading: bool,
    pub(crate) loaded: bool,
    pub(crate) truncated: bool,
    pub(crate) rev: u64,
    pub(crate) notes: Vec<WorkspaceNote>,
    pub(crate) outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    pub(crate) backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
}

impl WorkspaceLinkIndex {
    pub(crate) fn reset_for_root(&mut self, root: Option<PathBuf>) {
        self.root = root;
        self.root_canonical = None;
        self.index_gen = self.index_gen.wrapping_add(1);
        self.loading = false;
        self.loaded = false;
        self.truncated = false;
        self.notes.clear();
        self.outgoing.clear();
        self.backlinks.clear();
        self.rev = self.rev.wrapping_add(1);
    }

    pub(crate) fn needs_scan(&self, expected_root: &Path) -> bool {
        self.root.as_deref() != Some(expected_root) || (!self.loaded && !self.loading)
    }

    pub(crate) fn mark_loading(&mut self, root: PathBuf) -> u64 {
        if self.root.as_deref() != Some(root.as_path()) {
            self.reset_for_root(Some(root));
        } else {
            self.index_gen = self.index_gen.wrapping_add(1);
        }
        self.loading = true;
        self.rev = self.rev.wrapping_add(1);
        self.index_gen
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_full_scan(
        &mut self,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        truncated: bool,
    ) -> bool {
        self.apply_full_scan_retiring(
            root,
            root_canonical,
            index_gen,
            notes,
            outgoing,
            backlinks,
            truncated,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_full_scan_retiring(
        &mut self,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        truncated: bool,
    ) -> (bool, Option<RetiredLinkIndexData>) {
        if self.root.as_deref() != Some(root.as_path()) || self.index_gen != index_gen {
            return (
                false,
                Some(RetiredLinkIndexData {
                    notes,
                    outgoing,
                    backlinks,
                }),
            );
        }
        self.root_canonical = root_canonical;
        self.loading = false;
        self.loaded = true;
        self.truncated = truncated;
        let old_notes = std::mem::replace(&mut self.notes, notes);
        let old_outgoing = std::mem::replace(&mut self.outgoing, outgoing);
        let old_backlinks = std::mem::replace(&mut self.backlinks, backlinks);
        self.rev = self.rev.wrapping_add(1);
        let retired = if old_notes.is_empty() && old_outgoing.is_empty() && old_backlinks.is_empty()
        {
            None
        } else {
            Some(RetiredLinkIndexData {
                notes: old_notes,
                outgoing: old_outgoing,
                backlinks: old_backlinks,
            })
        };
        (true, retired)
    }

    #[cfg(test)]
    pub(crate) fn apply_file_refresh(
        &mut self,
        root: &Path,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
    ) -> bool {
        self.apply_file_refresh_retiring(root, index_gen, note, removed_canonical, links, backlinks)
            .0
    }

    pub(crate) fn apply_file_refresh_retiring(
        &mut self,
        root: &Path,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
    ) -> (bool, Option<RetiredLinkIndexData>) {
        if self.root.as_deref() != Some(root) || self.index_gen != index_gen {
            let retired =
                backlinks
                    .filter(|m| !m.is_empty())
                    .map(|backlinks| RetiredLinkIndexData {
                        notes: Vec::new(),
                        outgoing: HashMap::new(),
                        backlinks,
                    });
            return (false, retired);
        }
        if let Some(removed) = removed_canonical {
            self.notes.retain(|n| n.canonical_path != removed);
            self.outgoing.remove(&removed);
        }
        if let Some(note) = note {
            let canon = note.canonical_path.clone();
            insert_or_update_workspace_note(&mut self.notes, note);
            self.outgoing.insert(canon, links);
        }
        let retired = backlinks.and_then(|next| {
            let old = std::mem::replace(&mut self.backlinks, next);
            (!old.is_empty()).then_some(RetiredLinkIndexData {
                notes: Vec::new(),
                outgoing: HashMap::new(),
                backlinks: old,
            })
        });
        self.rev = self.rev.wrapping_add(1);
        (true, retired)
    }

    #[cfg(test)]
    pub(crate) fn rebuild_backlinks(&mut self) {
        self.backlinks.clear();
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let note_by_canon: HashMap<&Path, &WorkspaceNote> = self
            .notes
            .iter()
            .map(|n| (n.canonical_path.as_path(), n))
            .collect();

        for (source_canon, links) in &self.outgoing {
            let Some(source_note) = note_by_canon.get(source_canon.as_path()) else {
                continue;
            };
            let source_name = source_note
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| source_note.relative_path.clone());
            for link in links {
                let target_canon = if link.is_wikilink {
                    resolve_wikilink_to_canonical(
                        &link.raw_target,
                        Some(&source_note.path),
                        Some(root),
                        self.root_canonical.as_deref(),
                        &self.notes,
                    )
                } else {
                    resolve_relative_md_to_canonical(
                        &link.raw_target,
                        &source_note.path,
                        self.root_canonical.as_deref(),
                    )
                };
                let Some(target_canon) = target_canon else {
                    continue;
                };
                if &target_canon == source_canon {
                    continue;
                }
                self.backlinks
                    .entry(target_canon)
                    .or_default()
                    .push(BacklinkEntry {
                        source_path: source_note.path.clone(),
                        source_name: source_name.clone(),
                        source_relative: source_note.relative_path.clone(),
                        line_number: link.line_number,
                        byte_offset: link.byte_offset,
                        snippet: link.snippet.clone(),
                    });
            }
        }

        for entries in self.backlinks.values_mut() {
            sort_backlinks_entries(entries);
        }
    }

    pub(crate) fn backlinks_for(
        &self,
        active_path: Option<&Path>,
        active_canonical: Option<&Path>,
    ) -> &[BacklinkEntry] {
        if let Some(canon) = active_canonical
            && let Some(entries) = self.backlinks.get(canon)
        {
            return entries.as_slice();
        }
        if let Some(path) = active_path {
            if let Some(entries) = self.backlinks.get(path) {
                return entries.as_slice();
            }
            if let Ok(canon) = std::fs::canonicalize(path)
                && let Some(entries) = self.backlinks.get(&canon)
            {
                return entries.as_slice();
            }
        }
        &[]
    }
}

pub(crate) fn strip_markdown_ext(rel: &str) -> String {
    for suffix in [".markdown", ".md", ".mdx"] {
        if rel.len() > suffix.len() && rel[rel.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            return rel[..rel.len() - suffix.len()].to_owned();
        }
    }
    rel.to_owned()
}

pub(crate) fn split_target_and_heading(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    match trimmed.find('#') {
        Some(idx) => {
            let target = trimmed[..idx].trim();
            let heading = trimmed[idx + 1..].trim();
            let heading = (!heading.is_empty()).then_some(heading);
            (target, heading)
        }
        None => (trimmed, None),
    }
}

pub(crate) fn has_uri_scheme(raw: &str) -> bool {
    let prefix = match raw.find(['/', '\\', '?', '#']) {
        Some(idx) => &raw[..idx],
        None => raw,
    };
    prefix.contains(':')
}

pub(crate) fn is_safe_relative_target(target: &str) -> bool {
    if target.is_empty()
        || target.bytes().any(|b| b.is_ascii_control())
        || has_uri_scheme(target)
        || target.starts_with('/')
        || target.starts_with('\\')
    {
        return false;
    }
    let path = Path::new(target);
    if path.is_absolute() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

pub(crate) fn is_within_root(candidate: &Path, root_canonical: Option<&Path>) -> bool {
    let Some(root_canon) = root_canonical else {
        return true;
    };
    candidate.starts_with(root_canon)
}

fn try_existing_markdown_in_dir(
    dir: &Path,
    target: &str,
    root_canonical: Option<&Path>,
) -> Option<PathBuf> {
    let rel = Path::new(target);
    let mut candidates = Vec::with_capacity(4);
    if is_markdown_file(rel) {
        candidates.push(dir.join(rel));
    } else {
        candidates.push(dir.join(format!("{target}.md")));
        candidates.push(dir.join(format!("{target}.markdown")));
        candidates.push(dir.join(format!("{target}.mdx")));
        candidates.push(dir.join(rel));
    }
    for cand in candidates {
        if cand.is_file() && is_markdown_file(&cand) {
            let Some(canon) = crate::windows::canonicalize_path(&cand) else {
                continue;
            };
            if is_within_root(&canon, root_canonical) {
                return Some(canon);
            }
        }
    }
    None
}

pub(crate) fn resolve_wikilink_to_canonical(
    raw_target: &str,
    active_doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
    workspace_notes: &[WorkspaceNote],
) -> Option<PathBuf> {
    let (target_part, _heading) = split_target_and_heading(raw_target);
    if target_part.is_empty() {
        return active_doc_path
            .map(|p| crate::windows::canonicalize_path(p).unwrap_or_else(|| p.to_path_buf()));
    }
    if !is_safe_relative_target(target_part) {
        return None;
    }

    let root_canon_owned = workspace_root_canonical
        .map(Path::to_path_buf)
        .or_else(|| workspace_root.and_then(crate::windows::canonicalize_path));
    let root_canon = root_canon_owned.as_deref();

    // 1. Active document directory
    if let Some(base_dir) = active_doc_path.and_then(Path::parent)
        && let Some(found) = try_existing_markdown_in_dir(base_dir, target_part, root_canon)
    {
        return Some(found);
    }

    // 2. Workspace root directory
    if let Some(root) = workspace_root
        && let Some(found) = try_existing_markdown_in_dir(root, target_part, root_canon)
    {
        return Some(found);
    }

    // 3. Workspace note index lookup (exact relative_stem, case-insensitive relative_stem,
    //    exact stem, case-insensitive stem).
    let normalized = strip_markdown_ext(&target_part.replace('\\', "/"));
    let normalized_lower = normalized.to_lowercase();
    if let Some(note) = workspace_notes
        .iter()
        .find(|n| n.relative_stem == normalized)
        .or_else(|| {
            workspace_notes
                .iter()
                .find(|n| n.relative_stem.to_lowercase() == normalized_lower)
        })
        .or_else(|| workspace_notes.iter().find(|n| n.stem == normalized))
        .or_else(|| {
            workspace_notes
                .iter()
                .find(|n| n.stem.to_lowercase() == normalized_lower)
        })
        && is_within_root(&note.canonical_path, root_canon)
    {
        return Some(note.canonical_path.clone());
    }

    None
}

#[cfg(test)]
pub(crate) fn resolve_relative_md_to_canonical(
    raw_url: &str,
    source_path: &Path,
    root_canonical: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if has_uri_scheme(trimmed) {
        return None;
    }
    let path_part = match trimmed.find(['?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if path_part.is_empty() || path_part.starts_with("//") {
        return None;
    }
    let rel = Path::new(path_part);
    if rel.is_absolute() || !is_markdown_file(rel) {
        return None;
    }
    let base_dir = source_path.parent()?;
    let resolved = base_dir.join(rel);
    if !resolved.is_file() {
        return None;
    }
    let canon = crate::windows::canonicalize_path(&resolved).unwrap_or(resolved);
    if is_within_root(&canon, root_canonical) {
        Some(canon)
    } else {
        None
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(_)) => {
                    normalized.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => normalized.push(comp.as_os_str()),
            },
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

struct LinkLookupTables {
    by_path: HashMap<PathBuf, PathBuf>,
    by_relative_stem: HashMap<String, PathBuf>,
    by_relative_stem_lower: HashMap<String, PathBuf>,
    by_stem: HashMap<String, PathBuf>,
    by_stem_lower: HashMap<String, PathBuf>,
}

impl LinkLookupTables {
    fn build(notes: &[WorkspaceNote]) -> Self {
        let cap = notes.len();
        let mut by_path = HashMap::with_capacity(cap * 2);
        let mut by_relative_stem = HashMap::with_capacity(cap);
        let mut by_relative_stem_lower = HashMap::with_capacity(cap);
        let mut by_stem = HashMap::with_capacity(cap);
        let mut by_stem_lower = HashMap::with_capacity(cap);

        for note in notes {
            let norm_path = normalize_lexical_path(&note.path);
            by_path
                .entry(norm_path)
                .or_insert_with(|| note.canonical_path.clone());
            let norm_canon = normalize_lexical_path(&note.canonical_path);
            by_path
                .entry(norm_canon)
                .or_insert_with(|| note.canonical_path.clone());
            by_relative_stem
                .entry(note.relative_stem.clone())
                .or_insert_with(|| note.canonical_path.clone());
            by_relative_stem_lower
                .entry(note.relative_stem.to_lowercase())
                .or_insert_with(|| note.canonical_path.clone());
            by_stem
                .entry(note.stem.clone())
                .or_insert_with(|| note.canonical_path.clone());
            by_stem_lower
                .entry(note.stem.to_lowercase())
                .or_insert_with(|| note.canonical_path.clone());
        }

        Self {
            by_path,
            by_relative_stem,
            by_relative_stem_lower,
            by_stem,
            by_stem_lower,
        }
    }
}

fn try_indexed_markdown_in_dir(
    dir: &Path,
    target: &str,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let rel = Path::new(target);
    if is_markdown_file(rel) {
        let cand = normalize_lexical_path(&dir.join(rel));
        if let Some(canon) = lookup.by_path.get(&cand)
            && is_within_root(canon, root_canonical)
        {
            return Some(canon.clone());
        }
        return None;
    }
    for ext in [".md", ".markdown", ".mdx"] {
        let cand = normalize_lexical_path(&dir.join(format!("{target}{ext}")));
        if let Some(canon) = lookup.by_path.get(&cand)
            && is_within_root(canon, root_canonical)
        {
            return Some(canon.clone());
        }
    }
    None
}

fn resolve_wikilink_indexed(
    raw_target: &str,
    source_path: &Path,
    source_canonical: &Path,
    workspace_root: &Path,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let (target_part, _heading) = split_target_and_heading(raw_target);
    if target_part.is_empty() {
        return Some(source_canonical.to_path_buf());
    }
    if !is_safe_relative_target(target_part) {
        return None;
    }

    // 1. Active document directory
    if let Some(base_dir) = source_path.parent()
        && let Some(found) =
            try_indexed_markdown_in_dir(base_dir, target_part, root_canonical, lookup)
    {
        return Some(found);
    }

    // 2. Workspace root directory
    if let Some(found) =
        try_indexed_markdown_in_dir(workspace_root, target_part, root_canonical, lookup)
    {
        return Some(found);
    }

    // 3. Indexed workspace note lookup (exact relative_stem, case-insensitive relative_stem,
    //    exact stem, case-insensitive stem).
    let normalized = strip_markdown_ext(&target_part.replace('\\', "/"));
    let normalized_lower = normalized.to_lowercase();
    if let Some(canon) = lookup
        .by_relative_stem
        .get(&normalized)
        .or_else(|| lookup.by_relative_stem_lower.get(&normalized_lower))
        .or_else(|| lookup.by_stem.get(&normalized))
        .or_else(|| lookup.by_stem_lower.get(&normalized_lower))
        && is_within_root(canon, root_canonical)
    {
        return Some(canon.clone());
    }

    None
}

fn resolve_relative_md_indexed(
    raw_url: &str,
    source_path: &Path,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if has_uri_scheme(trimmed) {
        return None;
    }
    let path_part = match trimmed.find(['?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if path_part.is_empty() || path_part.starts_with("//") {
        return None;
    }
    let rel = Path::new(path_part);
    if rel.is_absolute() || !is_markdown_file(rel) {
        return None;
    }
    let base_dir = source_path.parent()?;
    let resolved = normalize_lexical_path(&base_dir.join(rel));
    let canon = lookup.by_path.get(&resolved)?;
    if is_within_root(canon, root_canonical) {
        Some(canon.clone())
    } else {
        None
    }
}

fn sort_backlinks_entries(entries: &mut Vec<BacklinkEntry>) {
    if entries.len() <= 1 {
        return;
    }
    let mut keyed: Vec<(String, BacklinkEntry)> = entries
        .drain(..)
        .map(|entry| (entry.source_relative.to_lowercase(), entry))
        .collect();
    keyed.sort_by(|(a_lower, a), (b_lower, b)| {
        a_lower
            .cmp(b_lower)
            .then_with(|| a.source_relative.cmp(&b.source_relative))
            .then_with(|| a.line_number.cmp(&b.line_number))
            .then_with(|| a.byte_offset.cmp(&b.byte_offset))
    });
    entries.extend(keyed.into_iter().map(|(_, entry)| entry));
}

fn compute_backlinks(
    root: &Path,
    root_canonical: Option<&Path>,
    notes: &[WorkspaceNote],
    outgoing: &HashMap<PathBuf, Vec<OutgoingLink>>,
) -> HashMap<PathBuf, Vec<BacklinkEntry>> {
    let lookup = LinkLookupTables::build(notes);
    let note_by_canon: HashMap<&Path, &WorkspaceNote> = notes
        .iter()
        .map(|n| (n.canonical_path.as_path(), n))
        .collect();

    let mut backlinks: HashMap<PathBuf, Vec<BacklinkEntry>> = HashMap::new();
    for (source_canon, links) in outgoing {
        let Some(source_note) = note_by_canon.get(source_canon.as_path()) else {
            continue;
        };
        let source_name = source_note
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source_note.relative_path.clone());
        for link in links {
            let target_canon = if link.is_wikilink {
                resolve_wikilink_indexed(
                    &link.raw_target,
                    &source_note.path,
                    source_canon,
                    root,
                    root_canonical,
                    &lookup,
                )
            } else {
                resolve_relative_md_indexed(
                    &link.raw_target,
                    &source_note.path,
                    root_canonical,
                    &lookup,
                )
            };
            let Some(target_canon) = target_canon else {
                continue;
            };
            if &target_canon == source_canon {
                continue;
            }
            backlinks
                .entry(target_canon)
                .or_default()
                .push(BacklinkEntry {
                    source_path: source_note.path.clone(),
                    source_name: source_name.clone(),
                    source_relative: source_note.relative_path.clone(),
                    line_number: link.line_number,
                    byte_offset: link.byte_offset,
                    snippet: link.snippet.clone(),
                });
        }
    }

    for entries in backlinks.values_mut() {
        sort_backlinks_entries(entries);
    }

    backlinks
}

pub(crate) fn extract_links_from_markdown(source: &str) -> Vec<OutgoingLink> {
    if source.is_empty() || !source.contains('[') {
        return Vec::new();
    }
    let mut links = Vec::new();
    let parser = Parser::new_ext(source, markdown_options()).into_offset_iter();
    for (event, range) in parser {
        if let Event::Start(Tag::Link {
            link_type,
            dest_url,
            ..
        }) = event
        {
            let is_wikilink = matches!(link_type, LinkType::WikiLink { .. });
            let raw_target = dest_url.into_string();
            if !is_wikilink && has_uri_scheme(&raw_target) {
                continue;
            }
            let offset = range.start.min(source.len());
            let (line_number, snippet) = line_and_snippet_at(source, offset);
            links.push(OutgoingLink {
                raw_target,
                is_wikilink,
                line_number,
                byte_offset: offset,
                snippet,
            });
        }
    }
    links
}

fn line_and_snippet_at(source: &str, byte_offset: usize) -> (usize, String) {
    let safe_offset = source.floor_char_boundary(byte_offset);
    let line_start = source[..safe_offset].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[safe_offset..]
        .find('\n')
        .map_or(source.len(), |i| safe_offset + i);
    let line_number = source[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
    let raw_line = source[line_start..line_end].trim();
    let snippet = if raw_line.chars().count() > MAX_SNIPPET_CHARS {
        let mut s: String = raw_line.chars().take(MAX_SNIPPET_CHARS).collect();
        s.push('…');
        s
    } else {
        raw_line.to_owned()
    };
    (line_number, snippet)
}

fn normalized_relative_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() && s != "." {
            parts.push(s.into_owned());
        }
    }
    if parts.is_empty() {
        rel.to_string_lossy().into_owned()
    } else {
        parts.join("/")
    }
}

fn build_workspace_note(root: &Path, path: PathBuf, canonical_path: PathBuf) -> WorkspaceNote {
    let relative_path = normalized_relative_path(root, &path);
    let relative_stem = strip_markdown_ext(&relative_path);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| relative_path.clone());
    let stem = strip_markdown_ext(&file_name);
    WorkspaceNote {
        path,
        canonical_path,
        relative_path,
        stem,
        relative_stem,
    }
}

fn sort_workspace_notes(notes: &mut Vec<WorkspaceNote>) {
    if notes.len() <= 1 {
        return;
    }
    let mut keyed: Vec<(String, WorkspaceNote)> = notes
        .drain(..)
        .map(|note| (note.relative_path.to_lowercase(), note))
        .collect();
    keyed.sort_by(|(a_lower, a), (b_lower, b)| {
        a_lower
            .cmp(b_lower)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    notes.extend(keyed.into_iter().map(|(_, note)| note));
}

fn insert_or_update_workspace_note(notes: &mut Vec<WorkspaceNote>, note: WorkspaceNote) {
    if let Some(existing) = notes
        .iter_mut()
        .find(|n| n.canonical_path == note.canonical_path)
    {
        *existing = note;
    } else {
        let new_lower = note.relative_path.to_lowercase();
        let insert_idx = notes.partition_point(|existing| {
            existing
                .relative_path
                .to_lowercase()
                .cmp(&new_lower)
                .then_with(|| existing.relative_path.cmp(&note.relative_path))
                .is_lt()
        });
        notes.insert(insert_idx, note);
    }
}

fn read_markdown_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

pub(crate) struct LinkIndexFullScanJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) index_gen: u64,
    pub(crate) max_files: usize,
    pub(crate) max_file_bytes: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct LinkIndexFileRefreshJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) file_path: PathBuf,
    pub(crate) index_gen: u64,
    pub(crate) max_file_bytes: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum LinkIndexResult {
    FullScan {
        window_key: String,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        truncated: bool,
    },
    FileRefresh {
        window_key: String,
        root: PathBuf,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
    },
}

pub(crate) struct RetiredLinkIndexData {
    #[allow(dead_code)]
    notes: Vec<WorkspaceNote>,
    #[allow(dead_code)]
    outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    #[allow(dead_code)]
    backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
}

struct WorkerWorkspaceState {
    root: PathBuf,
    root_canonical: Option<PathBuf>,
    index_gen: u64,
    notes: Vec<WorkspaceNote>,
    outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
}

type WorkerStateCache = Arc<Mutex<HashMap<String, WorkerWorkspaceState>>>;

enum LinkWorkerJob {
    FullScan {
        job: LinkIndexFullScanJob,
        cache: WorkerStateCache,
    },
    RefreshFile {
        job: LinkIndexFileRefreshJob,
        cache: WorkerStateCache,
    },
    ClearWindow {
        window_key: String,
        cache: WorkerStateCache,
    },
    RetireData(RetiredLinkIndexData),
}

struct LinkIndexPolicy;

impl WorkerPolicy for LinkIndexPolicy {
    type Queue = VecDeque<LinkWorkerJob>;
    type Job = LinkWorkerJob;
    type EnqueueOutput = ();
    type Result = LinkIndexResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-link-index";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        match &job {
            LinkWorkerJob::FullScan { job: scan, .. } => {
                // Drop any older pending jobs for this window.
                queue.retain(|existing| match existing {
                    LinkWorkerJob::FullScan { job: other, .. } => {
                        other.window_key != scan.window_key
                    }
                    LinkWorkerJob::RefreshFile { job: other, .. } => {
                        other.window_key != scan.window_key
                    }
                    LinkWorkerJob::ClearWindow { window_key, .. } => window_key != &scan.window_key,
                    LinkWorkerJob::RetireData(_) => true,
                });
            }
            LinkWorkerJob::RefreshFile { job: rf, .. } => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        LinkWorkerJob::RefreshFile { job: other, .. }
                            if other.window_key == rf.window_key
                                && other.file_path == rf.file_path
                                && other.index_gen == rf.index_gen
                    )
                });
            }
            LinkWorkerJob::ClearWindow { window_key, .. } => {
                queue.retain(|existing| match existing {
                    LinkWorkerJob::FullScan { job: other, .. } => &other.window_key != window_key,
                    LinkWorkerJob::RefreshFile { job: other, .. } => {
                        &other.window_key != window_key
                    }
                    LinkWorkerJob::ClearWindow {
                        window_key: other, ..
                    } => other != window_key,
                    LinkWorkerJob::RetireData(_) => true,
                });
            }
            LinkWorkerJob::RetireData(_) => {}
        }
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        execute_link_job(job)
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _| s.apply_completed_link_index());
        }
    }
}

#[derive(Default)]
pub(crate) struct LinkIndexWorker {
    worker: SingleThreadWorker<LinkIndexPolicy>,
    cache: WorkerStateCache,
}

impl LinkIndexWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn enqueue_full_scan(&mut self, job: LinkIndexFullScanJob) {
        self.worker.enqueue(LinkWorkerJob::FullScan {
            job,
            cache: Arc::clone(&self.cache),
        });
    }

    pub(crate) fn enqueue_file_refresh(&mut self, job: LinkIndexFileRefreshJob) {
        self.worker.enqueue(LinkWorkerJob::RefreshFile {
            job,
            cache: Arc::clone(&self.cache),
        });
    }

    pub(crate) fn clear_window(&mut self, window_key: &str) {
        if self.worker.has_pending_or_in_flight() {
            self.worker.enqueue(LinkWorkerJob::ClearWindow {
                window_key: window_key.to_owned(),
                cache: Arc::clone(&self.cache),
            });
        } else {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(window_key);
        }
    }

    pub(crate) fn retire_data(&mut self, data: RetiredLinkIndexData) {
        self.worker.enqueue(LinkWorkerJob::RetireData(data));
    }

    pub(crate) fn drain_completed(&self) -> Vec<LinkIndexResult> {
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
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        self.worker.last_worker_thread_id()
    }

    #[cfg(test)]
    pub(crate) fn cached_window_count(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[cfg(test)]
    pub(crate) fn cached_window_meta(&self, window_key: &str) -> Option<(PathBuf, u64, usize)> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(window_key)
            .map(|state| (state.root.clone(), state.index_gen, state.notes.len()))
    }
}

fn execute_link_job(
    job: LinkWorkerJob,
) -> Option<(LinkIndexResult, Option<rune::AppHandle<State>>)> {
    match job {
        LinkWorkerJob::RetireData(data) => {
            drop(data);
            None
        }
        LinkWorkerJob::ClearWindow { window_key, cache } => {
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&window_key);
            None
        }
        LinkWorkerJob::FullScan { job: scan, cache } => {
            let root_canonical = crate::windows::canonicalize_path(&scan.root);
            let mut notes = Vec::new();
            let mut outgoing = HashMap::new();
            let mut truncated = false;

            if let Ok(outcome) = scan_recursive_files(&scan.root, false, scan.max_files) {
                truncated = outcome.truncated;
                for file in outcome.files {
                    if !file.is_markdown {
                        continue;
                    }
                    let is_symlink = std::fs::symlink_metadata(&file.path)
                        .is_ok_and(|meta| meta.file_type().is_symlink());
                    let Some(canon) = (if is_symlink {
                        crate::windows::canonicalize_path(&file.path)
                    } else {
                        file.canonical_path
                            .or_else(|| crate::windows::canonicalize_path(&file.path))
                    }) else {
                        continue;
                    };
                    if !is_within_root(&canon, root_canonical.as_deref()) {
                        continue;
                    }
                    let links = read_markdown_capped(&file.path, scan.max_file_bytes)
                        .map(|content| extract_links_from_markdown(&content))
                        .unwrap_or_default();
                    let note = build_workspace_note(&scan.root, file.path, canon.clone());
                    notes.push(note);
                    outgoing.insert(canon, links);
                }
                sort_workspace_notes(&mut notes);
            }

            let backlinks =
                compute_backlinks(&scan.root, root_canonical.as_deref(), &notes, &outgoing);

            {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(
                    scan.window_key.clone(),
                    WorkerWorkspaceState {
                        root: scan.root.clone(),
                        root_canonical: root_canonical.clone(),
                        index_gen: scan.index_gen,
                        notes: notes.clone(),
                        outgoing: outgoing.clone(),
                    },
                );
            }

            Some((
                LinkIndexResult::FullScan {
                    window_key: scan.window_key,
                    root: scan.root,
                    root_canonical,
                    index_gen: scan.index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    truncated,
                },
                scan.wake_handle,
            ))
        }
        LinkWorkerJob::RefreshFile { job: rf, cache } => {
            let root_canonical = crate::windows::canonicalize_path(&rf.root);
            if !rf.file_path.is_file() || !is_markdown_file(&rf.file_path) {
                let mut removed = crate::windows::canonicalize_path(&rf.file_path)
                    .unwrap_or_else(|| rf.file_path.clone());
                let backlinks = {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(state) = guard.get_mut(&rf.window_key)
                        && state.root == rf.root
                        && state.index_gen == rf.index_gen
                    {
                        if let Some(existing) = state
                            .notes
                            .iter()
                            .find(|n| n.canonical_path == removed || n.path == rf.file_path)
                        {
                            removed = existing.canonical_path.clone();
                        }
                        state.notes.retain(|n| n.canonical_path != removed);
                        state.outgoing.remove(&removed);
                        Some(compute_backlinks(
                            &state.root,
                            state.root_canonical.as_deref(),
                            &state.notes,
                            &state.outgoing,
                        ))
                    } else {
                        None
                    }
                };
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: Some(removed),
                        links: Vec::new(),
                        backlinks,
                    },
                    rf.wake_handle,
                ));
            }

            let Some(canon) = crate::windows::canonicalize_path(&rf.file_path) else {
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: None,
                        links: Vec::new(),
                        backlinks: None,
                    },
                    rf.wake_handle,
                ));
            };
            if !is_within_root(&canon, root_canonical.as_deref()) {
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: None,
                        links: Vec::new(),
                        backlinks: None,
                    },
                    rf.wake_handle,
                ));
            }
            let links = read_markdown_capped(&rf.file_path, rf.max_file_bytes)
                .map(|content| extract_links_from_markdown(&content))
                .unwrap_or_default();
            let note = build_workspace_note(&rf.root, rf.file_path, canon.clone());
            let backlinks = {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(state) = guard.get_mut(&rf.window_key)
                    && state.root == rf.root
                    && state.index_gen == rf.index_gen
                {
                    insert_or_update_workspace_note(&mut state.notes, note.clone());
                    state.outgoing.insert(canon, links.clone());
                    Some(compute_backlinks(
                        &state.root,
                        state.root_canonical.as_deref(),
                        &state.notes,
                        &state.outgoing,
                    ))
                } else {
                    None
                }
            };
            Some((
                LinkIndexResult::FileRefresh {
                    window_key: rf.window_key,
                    root: rf.root,
                    index_gen: rf.index_gen,
                    note: Some(note),
                    removed_canonical: None,
                    links,
                    backlinks,
                },
                rf.wake_handle,
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Wiki-link autocomplete (`[[`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WikiLinkQuery {
    pub(crate) trigger_start: usize,
    pub(crate) caret: usize,
    pub(crate) query: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WikiLinkCandidate {
    pub(crate) note: WorkspaceNote,
    pub(crate) insert_target: String,
}

pub(crate) fn active_wikilink_query(
    text: &str,
    anchor: usize,
    focus: usize,
) -> Option<WikiLinkQuery> {
    if anchor != focus {
        return None;
    }
    let caret = text.floor_char_boundary(focus);
    let before = &text[..caret];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line_prefix = &before[line_start..];
    let open_rel = line_prefix.rfind("[[")?;
    let query = &line_prefix[open_rel + 2..];
    if query.contains(']') || query.contains('[') || query.contains('|') {
        return None;
    }
    Some(WikiLinkQuery {
        trigger_start: line_start + open_rel,
        caret,
        query: query.to_owned(),
    })
}

pub(crate) fn filter_wikilink_candidates(
    notes: &[WorkspaceNote],
    query: &str,
    active_canonical: Option<&Path>,
) -> Vec<WikiLinkCandidate> {
    let mut stem_counts: HashMap<String, usize> = HashMap::new();
    for note in notes {
        *stem_counts.entry(note.stem.to_lowercase()).or_insert(0) += 1;
    }

    let q = query.trim().to_lowercase();
    let mut scored: Vec<(u8, bool, WorkspaceNote, String)> = Vec::new();
    for note in notes {
        let stem_lower = note.stem.to_lowercase();
        let rel_lower = note.relative_stem.to_lowercase();
        let rank = if q.is_empty() || stem_lower.starts_with(&q) {
            0
        } else if stem_lower.contains(&q) {
            1
        } else if rel_lower.contains(&q) {
            2
        } else {
            continue;
        };
        let is_self = active_canonical.is_some_and(|p| p == note.canonical_path.as_path());
        let insert_target = if stem_counts.get(&stem_lower).copied().unwrap_or(0) <= 1 {
            note.stem.clone()
        } else {
            note.relative_stem.clone()
        };
        scored.push((rank, is_self, note.clone(), insert_target));
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.stem.to_lowercase().cmp(&b.2.stem.to_lowercase()))
            .then_with(|| {
                a.2.relative_path
                    .to_lowercase()
                    .cmp(&b.2.relative_path.to_lowercase())
            })
    });

    scored
        .into_iter()
        .take(50)
        .map(|(_, _, note, insert_target)| WikiLinkCandidate {
            note,
            insert_target,
        })
        .collect()
}

pub(crate) fn active_doc_wikilink_query(s: &State) -> Option<(Option<u64>, WikiLinkQuery)> {
    let doc = s.active_document()?;
    match doc.mode {
        DocumentMode::Preview => {
            let block_id = doc.focused_block?;
            let q = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |block| {
                    let edit = block.rich_edit()?;
                    active_wikilink_query(&edit.text, edit.anchor, edit.focus)
                })
                .flatten()?;
            if doc.wikilink_dismissed == Some((Some(block_id), q.trigger_start)) {
                return None;
            }
            Some((Some(block_id), q))
        }
        DocumentMode::Source => {
            if !doc.edit.focused {
                return None;
            }
            let q = active_wikilink_query(&doc.edit.text, doc.edit.anchor, doc.edit.focus)?;
            if doc.wikilink_dismissed == Some((None, q.trigger_start)) {
                return None;
            }
            Some((None, q))
        }
        DocumentMode::Split => {
            if doc.edit.focused {
                let q = active_wikilink_query(&doc.edit.text, doc.edit.anchor, doc.edit.focus)?;
                if doc.wikilink_dismissed == Some((None, q.trigger_start)) {
                    return None;
                }
                return Some((None, q));
            }
            let block_id = doc.focused_block?;
            let q = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |block| {
                    let edit = block.rich_edit()?;
                    active_wikilink_query(&edit.text, edit.anchor, edit.focus)
                })
                .flatten()?;
            if doc.wikilink_dismissed == Some((Some(block_id), q.trigger_start)) {
                return None;
            }
            Some((Some(block_id), q))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveWikiLinkPopup {
    /// `Some(block_id)` when open for a rich preview block, `None` when open for the source editor.
    pub(crate) block_id: Option<u64>,
    /// Index of the currently highlighted option, if any candidates match.
    pub(crate) active_option: Option<usize>,
}

pub(crate) fn active_wikilink_popup(s: &State) -> Option<ActiveWikiLinkPopup> {
    s.folder_tree.root.as_ref()?;
    let (block_id, query) = active_doc_wikilink_query(s)?;
    let doc = s.active_document()?;
    let candidates = filter_wikilink_candidates(
        &s.folder_tree.link_index.notes,
        &query.query,
        doc.canonical_path(),
    );
    let active_option = if candidates.is_empty() {
        None
    } else {
        Some(doc.wikilink_selected.min(candidates.len() - 1))
    };
    Some(ActiveWikiLinkPopup {
        block_id,
        active_option,
    })
}

pub(crate) fn wikilink_autocomplete_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    if s.folder_tree.root.is_none() {
        return;
    }
    let Some((block_id, query)) = active_doc_wikilink_query(s) else {
        return;
    };
    let Some(doc) = s.active_document() else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    let candidates = filter_wikilink_candidates(
        &s.folder_tree.link_index.notes,
        &query.query,
        doc.canonical_path(),
    );
    let candidates_len = candidates.len();
    let selected = if candidates_len == 0 {
        0
    } else {
        doc.wikilink_selected.min(candidates_len - 1)
    };

    let mut list = col().w_full().padding(4.0).gap(2.0);
    if candidates.is_empty() {
        let msg = if s.folder_tree.link_index.loading {
            t.backlinks_loading
        } else {
            t.no_matching_notes
        };
        list = list.child(crate::ui::status_region(
            row()
                .key("wikilink-empty-status")
                .label(msg)
                .w_full()
                .px(10.0)
                .py(8.0)
                .child(text(msg).font(k.ty.ui_compact).color(c.text_faint)),
        ));
    } else {
        for (idx, cand) in candidates.into_iter().enumerate() {
            let active_row = idx == selected;
            let row_bg = if active_row {
                c.layer_02
            } else {
                rune::Color::TRANSPARENT
            };
            let target_for_click = cand.insert_target.clone();
            let trigger_start = query.trigger_start;
            let caret = query.caret;
            let show_subpath = cand.note.relative_stem != cand.note.stem;
            let mut label_col = col().grow(1.0).min_w(0.0).gap(1.0).a11y_hidden().child(
                text(cand.note.stem.clone())
                    .font(k.ty.ui_compact)
                    .color(c.text_base)
                    .truncate(),
            );
            if show_subpath {
                label_col = label_col.child(
                    text(cand.note.relative_path.clone())
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                );
            }
            let item_row = crate::ui::scaled_row_height(
                row().key(format!("wikilink-item-{idx}")).w_full(),
                k,
                if show_subpath { 40.0 } else { 32.0 },
                4.0,
            )
            .px(8.0)
            .center_y()
            .radius(6.0)
            .fill(row_bg)
            .hover(c.hover)
            .press(c.pressed)
            .child(label_col);

            let item = crate::ui::accessible_listbox_option(
                item_row,
                cand.note.relative_path.clone(),
                active_row,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    s.clear_overlay_focus(crate::app::OverlayKind::WikiLinkAutocomplete);
                    if let Some(doc) = s.active_document_mut() {
                        doc.apply_wikilink_completion(
                            block_id,
                            trigger_start,
                            caret,
                            &target_for_click,
                            tx,
                        );
                    }
                },
            );
            list = list.child(item);
        }
    }

    let scroll_list = col()
        .key("wikilink-menu-scroll")
        .w_full()
        .max_h(320.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(k);

    let mut menu = crate::ui::accessible_listbox(
        col()
            .key("wikilink-menu")
            .w(crate::ui::scaled_width(k, 280.0))
            .radius(10.0)
            .fill(c.bg_base)
            .border(1.0, hairline)
            .clip_rounded(10.0)
            .child(scroll_list),
        t.wikilink_autocomplete_label,
    );
    if candidates_len > 0 {
        let count_msg = crate::i18n::wikilink_result_count(lang, candidates_len);
        menu = menu.child(crate::ui::status_region(
            row()
                .key("wikilink-status")
                .label(count_msg.clone())
                .w_full()
                .px(10.0)
                .py(4.0)
                .child(text(count_msg).font(k.ty.small).color(c.text_faint)),
        ));
    }

    let anchor_key = match block_id {
        Some(id) => format!("rich-block-{id}"),
        None => "source-editor".to_owned(),
    };
    let menu = k.elevate(menu, &k.elevation.overlay).anchored_fit(
        anchor_key,
        Side::Bottom,
        Align::Start,
        6.0,
    );
    overlays.push(menu);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        DocumentOrigin, LinkTarget, OpenDocument, resolve_link_target_in_workspace,
    };
    use crate::rich_md::{
        LinkRefMap, decode_wikilink_url, encode_wikilink_url, parse_inline_markdown_with_refs,
        serialize_inline_markdown,
    };
    use rune::Mark;

    #[test]
    fn wikilinks_parse_and_roundtrip_losslessly() {
        let cases = [
            ("See [[Note]] here.", "See Note here.", "Note"),
            ("Path [[sub/Note]] ok.", "Path sub/Note ok.", "sub/Note"),
            ("Alias [[Note|Display]] ok.", "Alias Display ok.", "Note"),
            (
                "Heading [[Note#Section]] ok.",
                "Heading Note#Section ok.",
                "Note#Section",
            ),
            (
                "Both [[Note#Section|Display]] ok.",
                "Both Display ok.",
                "Note#Section",
            ),
        ];
        let refs = LinkRefMap::default();
        for (raw, expected_text, expected_target) in cases {
            let edit = parse_inline_markdown_with_refs(raw, &refs);
            assert_eq!(edit.text, expected_text, "display text for {raw}");
            let link_url = edit
                .marks()
                .iter()
                .find_map(|m| match &m.mark {
                    Mark::Link(u) => Some(u.as_str()),
                    _ => None,
                })
                .expect("expected Mark::Link");
            assert_eq!(decode_wikilink_url(link_url), Some(expected_target));
            assert_eq!(
                serialize_inline_markdown(&edit),
                raw,
                "lossless roundtrip for {raw}"
            );
        }
    }

    #[test]
    fn unmodified_document_with_wikilinks_has_zero_diff() {
        let src =
            "# Title\n\nLink to [[Note]], [[sub/Note]], [[Note|Display]], and [[Note#Section]].\n";
        let doc = OpenDocument::new(src.to_owned(), DocumentOrigin::File(PathBuf::from("a.md")));
        assert_eq!(doc.markdown_text(), src);
    }

    #[test]
    fn resolve_wikilink_relative_workspace_heading_create_and_guardrails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let active = root.join("index.md");
        let sibling = root.join("Note.md");
        let nested = root.join("sub/Deep.md");
        std::fs::write(&active, "# Index\n").unwrap();
        std::fs::write(&sibling, "# Note\n## Section\n").unwrap();
        std::fs::write(&nested, "# Deep\n").unwrap();

        let root_canon = crate::windows::canonicalize_path(root);
        let sibling_canon = crate::windows::canonicalize_path(&sibling).unwrap();
        let nested_canon = crate::windows::canonicalize_path(&nested).unwrap();
        let active_canon = crate::windows::canonicalize_path(&active).unwrap();

        let notes = vec![
            build_workspace_note(root, active.clone(), active_canon.clone()),
            build_workspace_note(root, sibling.clone(), sibling_canon.clone()),
            build_workspace_note(root, nested.clone(), nested_canon.clone()),
        ];

        // Bare stem in active dir
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Note"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdown(sibling_canon.clone()))
        );

        // Workspace-wide bare stem in subdirectory
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Deep"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdown(nested_canon.clone()))
        );

        // Explicit subpath with heading fragment
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Note#Section"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdownHeading {
                path: sibling_canon,
                heading: "Section".to_owned(),
            })
        );

        // Missing target resolves to CreateMarkdown inside active folder
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("New Note"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::CreateMarkdown {
                path: root.join("New Note.md"),
            })
        );

        // Guardrails: reject path traversal and unsafe URI schemes
        for bad in [
            "../outside",
            "sub/../../outside",
            "/etc/passwd",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                resolve_link_target_in_workspace(
                    &encode_wikilink_url(bad),
                    Some(&active),
                    Some(root),
                    root_canon.as_deref(),
                    &notes,
                ),
                None,
                "expected {bad} to be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn wikilink_click_to_create_rejects_escaping_symlinks_and_allows_in_workspace_symlinks() {
        use crate::document::{LinkTargetError, resolve_link_target_in_workspace_result};
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        let real_sub = ws.join("real_sub");
        std::fs::create_dir_all(&real_sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let active = ws.join("Index.md");
        std::fs::write(&active, "# Index\n").unwrap();
        let outside_existing = outside.join("existing.md");
        std::fs::write(&outside_existing, "# Secret\n").unwrap();

        let ext_link = ws.join("ext_link");
        symlink(&outside, &ext_link).expect("directory symlink outside workspace");

        let dangling_file = ws.join("dangling.md");
        symlink(outside.join("pwn.md"), &dangling_file).expect("dangling file symlink");

        let dangling_dir = ws.join("dangling_dir");
        symlink(outside.join("nonexistent_dir"), &dangling_dir).expect("dangling dir symlink");

        let in_ws_link = ws.join("alias");
        symlink(&real_sub, &in_ws_link).expect("in-workspace directory symlink");

        let ws_canon = crate::windows::canonicalize_path(&ws);
        let notes: Vec<WorkspaceNote> = Vec::new();

        // Escaping directory symlink with non-existent nested target is rejected.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/subdir/mdx-canary"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Escaping directory symlink pointing to an existing external file is rejected
        // rather than falling through to CreateMarkdown.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/existing"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Dangling file symlink pointing outside the workspace is rejected.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("dangling"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Dangling directory symlink is rejected because canonicalization fails.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("dangling_dir/note"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Valid in-workspace directory symlink continues to resolve to CreateMarkdown.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("alias/nested/new-note"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Ok(LinkTarget::CreateMarkdown {
                path: ws.join("alias/nested/new-note.md"),
            })
        );

        // Without an open workspace folder, containment falls back to canonicalized base_dir.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/subdir/mdx-canary"),
                Some(&active),
                None,
                None,
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("fresh_sub/new-note"),
                Some(&active),
                None,
                None,
                &notes,
            ),
            Ok(LinkTarget::CreateMarkdown {
                path: ws.join("fresh_sub/new-note.md"),
            })
        );
    }

    #[test]
    fn background_link_index_worker_builds_backlinks_skips_hidden_and_discards_stale_gen() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();

        let target = root.join("Target.md");
        let source_wiki = root.join("sub/SourceWiki.md");
        let source_md = root.join("SourceMd.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(
            &source_wiki,
            "First line\nSee [[Target|the target]] here.\n",
        )
        .unwrap();
        std::fs::write(&source_md, "Standard [link](Target.md) here.\n").unwrap();
        std::fs::write(root.join(".git/ignored.md"), "[[Target]]\n").unwrap();
        std::fs::write(root.join(".obsidian/ignored.md"), "[[Target]]\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());

        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();

        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "link indexer must run on a background thread"
        );

        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        match results.into_iter().next().unwrap() {
            LinkIndexResult::FullScan {
                root: res_root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                truncated,
                ..
            } => {
                assert!(index.apply_full_scan(
                    res_root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    truncated,
                ));
            }
            _ => panic!("expected FullScan result"),
        }

        // Hidden directories (.git and .obsidian) must not be indexed
        assert_eq!(index.notes.len(), 3);
        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let backlinks = index.backlinks_for(Some(&target), Some(&target_canon));
        assert_eq!(backlinks.len(), 2);
        assert!(
            backlinks
                .iter()
                .any(|b| b.source_name == "SourceMd.md" && b.line_number == 1)
        );
        assert!(
            backlinks
                .iter()
                .any(|b| b.source_name == "SourceWiki.md" && b.line_number == 2)
        );

        // Incremental single-file refresh updates backlinks when a file is edited & saved
        std::fs::write(&source_md, "No more link here.\n").unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: source_md.clone(),
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FileRefresh {
                root: r,
                index_gen,
                note,
                removed_canonical,
                links,
                backlinks,
                ..
            } = res
            {
                assert!(backlinks.is_some());
                assert!(index.apply_file_refresh(
                    &r,
                    index_gen,
                    note,
                    removed_canonical,
                    links,
                    backlinks,
                ));
            }
        }
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            1
        );

        // Stale generation cancellation: bump gen and ensure old gen result is rejected
        let _gen2 = index.mark_loading(root.to_path_buf());
        assert!(!index.apply_full_scan(
            root.to_path_buf(),
            None,
            gen1,
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            false,
        ));
    }

    #[test]
    fn wikilink_autocomplete_query_filter_and_disambiguation() {
        assert_eq!(
            active_wikilink_query("hello [[Pro", 11, 11),
            Some(WikiLinkQuery {
                trigger_start: 6,
                caret: 11,
                query: "Pro".to_owned(),
            })
        );
        assert_eq!(active_wikilink_query("hello [[Done]]", 14, 14), None);
        assert_eq!(active_wikilink_query("hello [[Note|alias", 18, 18), None);
        assert_eq!(active_wikilink_query("hello [[Pro", 6, 11), None);

        let notes = vec![
            WorkspaceNote {
                path: PathBuf::from("/v/Project Plan.md"),
                canonical_path: PathBuf::from("/v/Project Plan.md"),
                relative_path: "Project Plan.md".to_owned(),
                stem: "Project Plan".to_owned(),
                relative_stem: "Project Plan".to_owned(),
            },
            WorkspaceNote {
                path: PathBuf::from("/v/a/Dup.md"),
                canonical_path: PathBuf::from("/v/a/Dup.md"),
                relative_path: "a/Dup.md".to_owned(),
                stem: "Dup".to_owned(),
                relative_stem: "a/Dup".to_owned(),
            },
            WorkspaceNote {
                path: PathBuf::from("/v/b/Dup.md"),
                canonical_path: PathBuf::from("/v/b/Dup.md"),
                relative_path: "b/Dup.md".to_owned(),
                stem: "Dup".to_owned(),
                relative_stem: "b/Dup".to_owned(),
            },
        ];

        let filtered = filter_wikilink_candidates(&notes, "pro", None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].insert_target, "Project Plan");

        let dups = filter_wikilink_candidates(&notes, "dup", None);
        assert_eq!(dups.len(), 2);
        assert_eq!(dups[0].insert_target, "a/Dup");
        assert_eq!(dups[1].insert_target, "b/Dup");
    }

    #[test]
    fn link_index_worker_coalesces_redundant_pending_jobs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let note_a = root.join("A.md");
        let note_b = root.join("B.md");
        std::fs::write(&note_a, "See [[B]].\n").unwrap();
        std::fs::write(&note_b, "# B\n").unwrap();

        let make_scan = |window_key: &str, index_gen: u64| LinkIndexFullScanJob {
            window_key: window_key.to_owned(),
            root: root.to_path_buf(),
            index_gen,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        };
        let make_refresh =
            |window_key: &str, file_path: &Path, index_gen: u64| LinkIndexFileRefreshJob {
                window_key: window_key.to_owned(),
                root: root.to_path_buf(),
                file_path: file_path.to_path_buf(),
                index_gen,
                max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
                wake_handle: None,
            };

        let mut worker = LinkIndexWorker::new();
        // Hold the first job briefly so subsequent enqueues coalesce in the pending queue.
        worker
            .worker
            .set_artificial_delay(Some(std::time::Duration::from_millis(100)));
        worker.enqueue_full_scan(make_scan("blocker", 1));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 1));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 1));
        worker.enqueue_file_refresh(make_refresh("other", &note_b, 1));
        // A full scan for "primary" drops all older pending jobs for "primary" but keeps "other".
        worker.enqueue_full_scan(make_scan("primary", 2));
        // Duplicate refreshes for the same (window, path, gen) coalesce into one.
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 2));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 2));
        worker.worker.set_artificial_delay(None);
        worker.flush();

        assert_eq!(worker.worker.jobs_completed(), 4);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 4);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FullScan { window_key, index_gen: 1, .. } if window_key == "blocker"
        ));
        assert!(matches!(
            &results[1],
            LinkIndexResult::FileRefresh { window_key, index_gen: 1, .. } if window_key == "other"
        ));
        assert!(matches!(
            &results[2],
            LinkIndexResult::FullScan { window_key, index_gen: 2, .. } if window_key == "primary"
        ));
        assert!(matches!(
            &results[3],
            LinkIndexResult::FileRefresh { window_key, index_gen: 2, .. } if window_key == "primary"
        ));
    }

    #[test]
    fn link_index_worker_falls_back_synchronously_on_spawn_failure() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let target = root.join("Target.md");
        let source = root.join("Source.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&source, "See [[Target]].\n").unwrap();

        let main_thread = std::thread::current().id();
        let mut worker = LinkIndexWorker::new();
        worker.worker.set_force_spawn_failure(true);

        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });

        assert!(!worker.worker.has_worker());
        assert!(!worker.has_pending_or_in_flight());
        assert_eq!(worker.last_worker_thread_id(), Some(main_thread));
        assert_eq!(worker.worker.jobs_completed(), 1);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FullScan { window_key, notes, backlinks, .. }
                if window_key == "primary" && notes.len() == 2 && backlinks.len() == 1
        ));

        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: source,
            index_gen: 1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });

        assert!(!worker.worker.has_worker());
        assert_eq!(worker.last_worker_thread_id(), Some(main_thread));
        assert_eq!(worker.worker.jobs_completed(), 2);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FileRefresh { window_key, links, backlinks: Some(backlinks), .. }
                if window_key == "primary" && links.len() == 1 && backlinks.len() == 1
        ));
    }

    #[test]
    fn indexed_resolution_matches_legacy_across_extensions_nesting_case_self_and_out_of_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let outside_note = outside.join("Secret.md");
        std::fs::write(&outside_note, "# Secret\n").unwrap();

        let files: &[(&str, &str)] = &[
            (
                "RootNote.md",
                "# Root\n[[#Root]] [[RootNote]] [[Dup]] [[dup]] [[MixedCase]] [[mixedcase]] [[MultiExt]] [[OnlyMdx]] [[OnlyMarkdown]] [rel](sub/deep/Nested.markdown#h) [out](../outside/Secret.md)\n",
            ),
            (
                "MultiExt.md",
                "# Multi MD\nSee [[RootNote]] and [md](a/Dup.md).\n",
            ),
            ("MultiExt.markdown", "# Multi Markdown\n"),
            ("MultiExt.mdx", "# Multi MDX\n"),
            ("OnlyMarkdown.markdown", "# Only Markdown\n"),
            ("OnlyMdx.mdx", "# Only MDX\n"),
            (
                "a/Dup.md",
                "# A Dup\nSee [[Dup]] and [[sub/deep/Nested]] and [[SUB/DEEP/NESTED]] and [up](../RootNote.md?x=1#top).\n",
            ),
            (
                "b/Dup.md",
                "# B Dup\nSee [[a/Dup]] and [self](Dup.md) and [sibling](../a/Dup.md).\n",
            ),
            (
                "a/MixedCase.md",
                "# A Mixed\nSee [[b/Dup]] and [[OnlyMdx]].\n",
            ),
            ("b/mixedcase.md", "# B Mixed\nSee [[a/MixedCase]].\n"),
            (
                "sub/deep/Nested.markdown",
                "# Nested\nSee [[./Sibling]] and [[RootNote]] and [sib](./Sibling.mdx) and [up](../../RootNote.md) and [escape](../../../outside/Secret.md).\n",
            ),
            (
                "sub/deep/Sibling.mdx",
                "# Sibling\nSee [[Nested]] and [[../outside]] and [[javascript:alert(1)]].\n",
            ),
        ];

        for (rel, content) in files {
            std::fs::write(root.join(rel), content).unwrap();
        }

        let root_canon = crate::windows::canonicalize_path(&root);
        let mut notes = Vec::new();
        let mut outgoing = HashMap::new();
        for (rel, content) in files {
            let path = root.join(rel);
            let canon = crate::windows::canonicalize_path(&path).unwrap();
            notes.push(build_workspace_note(&root, path, canon.clone()));
            outgoing.insert(canon, extract_links_from_markdown(content));
        }
        sort_workspace_notes(&mut notes);

        let lookup = LinkLookupTables::build(&notes);

        // Verify per-link resolution parity against legacy resolvers.
        for note in &notes {
            let links = outgoing.get(&note.canonical_path).unwrap();
            for link in links {
                if link.is_wikilink {
                    let legacy = resolve_wikilink_to_canonical(
                        &link.raw_target,
                        Some(&note.path),
                        Some(&root),
                        root_canon.as_deref(),
                        &notes,
                    );
                    let indexed = resolve_wikilink_indexed(
                        &link.raw_target,
                        &note.path,
                        &note.canonical_path,
                        &root,
                        root_canon.as_deref(),
                        &lookup,
                    );
                    assert_eq!(
                        indexed, legacy,
                        "wikilink mismatch for {:?} in {}",
                        link.raw_target, note.relative_path
                    );
                } else {
                    let legacy = resolve_relative_md_to_canonical(
                        &link.raw_target,
                        &note.path,
                        root_canon.as_deref(),
                    );
                    let indexed = resolve_relative_md_indexed(
                        &link.raw_target,
                        &note.path,
                        root_canon.as_deref(),
                        &lookup,
                    );
                    assert_eq!(
                        indexed, legacy,
                        "relative md link mismatch for {:?} in {}",
                        link.raw_target, note.relative_path
                    );
                }
            }
        }

        // Verify full backlink map and sort order parity against legacy rebuild_backlinks.
        let indexed_backlinks = compute_backlinks(&root, root_canon.as_deref(), &notes, &outgoing);
        let mut legacy_index = WorkspaceLinkIndex {
            root: Some(root.clone()),
            root_canonical: root_canon,
            notes,
            outgoing,
            ..WorkspaceLinkIndex::default()
        };
        legacy_index.rebuild_backlinks();

        assert_eq!(indexed_backlinks, legacy_index.backlinks);
        // Out-of-root target must never appear in backlinks.
        let outside_canon = crate::windows::canonicalize_path(&outside_note).unwrap();
        assert!(!indexed_backlinks.contains_key(&outside_canon));
    }

    #[test]
    fn apply_file_refresh_updates_backlinks_off_thread_without_ui_disk_probes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        std::fs::create_dir_all(&root).unwrap();

        let target_a = root.join("TargetA.md");
        let target_b = root.join("TargetB.md");
        let source = root.join("Source.md");
        std::fs::write(&target_a, "# A\n").unwrap();
        std::fs::write(&target_b, "# B\n").unwrap();
        std::fs::write(&source, "Points to [[TargetA]].\n").unwrap();

        let target_a_canon = crate::windows::canonicalize_path(&target_a).unwrap();
        let target_b_canon = crate::windows::canonicalize_path(&target_b).unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());

        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FullScan {
                root: r,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                truncated,
                ..
            } = res
            {
                assert!(index.apply_full_scan(
                    r,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    truncated,
                ));
            }
        }
        assert_eq!(index.backlinks_for(None, Some(&target_a_canon)).len(), 1);
        assert_eq!(index.backlinks_for(None, Some(&target_b_canon)).len(), 0);

        // Edit Source.md so it links to TargetB instead of TargetA, then refresh on worker.
        std::fs::write(&source, "Now links to [[TargetB]] and [b](TargetB.md).\n").unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            file_path: source.clone(),
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "file refresh must compute backlinks on background thread"
        );
        let refresh_results = worker.drain_completed();
        assert_eq!(refresh_results.len(), 1);

        // Remove all workspace files from disk BEFORE applying the refresh on the UI thread.
        // If apply_file_refresh performed any is_file/canonicalize disk probes, backlink
        // resolution would fail to find TargetB.md.
        std::fs::remove_dir_all(&root).unwrap();

        match refresh_results.into_iter().next().unwrap() {
            LinkIndexResult::FileRefresh {
                root: r,
                index_gen,
                note,
                removed_canonical,
                links,
                backlinks,
                ..
            } => {
                assert!(backlinks.is_some());
                assert!(index.apply_file_refresh(
                    &r,
                    index_gen,
                    note,
                    removed_canonical,
                    links,
                    backlinks,
                ));
            }
            _ => panic!("expected FileRefresh result"),
        }

        assert_eq!(index.backlinks_for(None, Some(&target_a_canon)).len(), 0);
        let b_backlinks = index.backlinks_for(None, Some(&target_b_canon));
        assert_eq!(b_backlinks.len(), 2);
        assert!(b_backlinks.iter().all(|b| b.source_name == "Source.md"));
    }

    #[test]
    fn worker_cache_evicts_on_root_switch_gen_bump_and_clear_window() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root_a = tmp.path().join("ws_a");
        let root_b = tmp.path().join("ws_b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("A.md"), "# A\n").unwrap();
        std::fs::write(root_b.join("B1.md"), "# B1\n").unwrap();
        std::fs::write(root_b.join("B2.md"), "[[B1]]\n").unwrap();

        let mut worker = LinkIndexWorker::new();
        assert_eq!(worker.cached_window_count(), 0);

        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root_a.clone(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "win-2".to_owned(),
            root: root_a.clone(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let _ = worker.drain_completed();
        assert_eq!(worker.cached_window_count(), 2);
        assert_eq!(worker.cached_window_meta("primary"), Some((root_a, 1, 1)));

        // Switching roots and bumping index_gen replaces the primary cache entry in place.
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root_b.clone(),
            index_gen: 2,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let _ = worker.drain_completed();
        assert_eq!(worker.cached_window_count(), 2);
        assert_eq!(worker.cached_window_meta("primary"), Some((root_b, 2, 2)));

        // Clearing closed windows frees their worker cache entries.
        worker.clear_window("win-2");
        worker.flush();
        assert_eq!(worker.cached_window_count(), 1);
        assert_eq!(worker.cached_window_meta("win-2"), None);

        worker.clear_window("primary");
        worker.flush();
        assert_eq!(worker.cached_window_count(), 0);
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn benchmark_backlink_apply_5000_notes_ui_thread_latency() {
        use std::time::Instant;

        const NOTE_COUNT: usize = 5_000;
        const FOLDERS: usize = 50;

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("vault");
        for f in 0..FOLDERS {
            std::fs::create_dir_all(root.join(format!("dir_{f:02}"))).unwrap();
        }
        for i in 0..NOTE_COUNT {
            let folder = i % FOLDERS;
            let next_i = (i + 1) % NOTE_COUNT;
            let far_i = (i + 137) % NOTE_COUNT;
            let next_folder = next_i % FOLDERS;
            let path = root.join(format!("dir_{folder:02}/note_{i:04}.md"));
            let content = format!(
                "# Note {i}\n\nWiki [[note_{far_i:04}]] and [rel](../dir_{next_folder:02}/note_{next_i:04}.md).\n"
            );
            std::fs::write(&path, content).unwrap();
        }

        let mut worker = LinkIndexWorker::new();
        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());

        let scan_start = Instant::now();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let worker_scan_elapsed = scan_start.elapsed();

        let full_scan_res = worker.drain_completed().into_iter().next().unwrap();
        let (
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_truncated,
        ) = match full_scan_res {
            LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                truncated,
                ..
            } => (
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                truncated,
            ),
            _ => panic!("expected FullScan"),
        };

        // Measure legacy synchronous UI-thread rebuild_backlinks (before).
        let mut legacy_index = WorkspaceLinkIndex {
            root: Some(res_root.clone()),
            root_canonical: res_root_canon.clone(),
            index_gen: res_gen,
            notes: res_notes.clone(),
            outgoing: res_outgoing.clone(),
            ..WorkspaceLinkIndex::default()
        };
        let legacy_start = Instant::now();
        legacy_index.rebuild_backlinks();
        let legacy_full_elapsed = legacy_start.elapsed();

        // Measure new UI-thread apply_full_scan (after, matching State::apply_completed_link_index).
        let ui_full_start = Instant::now();
        let (applied, retired) = index.apply_full_scan_retiring(
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_truncated,
        );
        assert!(applied);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_full_elapsed = ui_full_start.elapsed();
        assert_eq!(index.notes.len(), NOTE_COUNT);
        assert_eq!(index.backlinks, legacy_index.backlinks);

        // Single-file save refresh.
        let edited = root.join("dir_00/note_0000.md");
        std::fs::write(&edited, "# Note 0\n\nUpdated [[note_0042]].\n").unwrap();
        let refresh_start = Instant::now();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            file_path: edited,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let worker_refresh_elapsed = refresh_start.elapsed();

        let refresh_res = worker.drain_completed().into_iter().next().unwrap();
        let (rf_root, rf_gen, rf_note, rf_removed, rf_links, rf_backlinks) = match refresh_res {
            LinkIndexResult::FileRefresh {
                root,
                index_gen,
                note,
                removed_canonical,
                links,
                backlinks,
                ..
            } => (root, index_gen, note, removed_canonical, links, backlinks),
            _ => panic!("expected FileRefresh"),
        };

        // Measure new UI-thread apply_file_refresh (after, matching State::apply_completed_link_index).
        let ui_refresh_start = Instant::now();
        let (applied, retired) = index.apply_file_refresh_retiring(
            &rf_root,
            rf_gen,
            rf_note,
            rf_removed,
            rf_links,
            rf_backlinks,
        );
        assert!(applied);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_refresh_elapsed = ui_refresh_start.elapsed();
        worker.flush();

        // Measure legacy synchronous UI-thread rebuild_backlinks after single-file refresh.
        let legacy_refresh_start = Instant::now();
        index.rebuild_backlinks();
        let legacy_refresh_elapsed = legacy_refresh_start.elapsed();

        let full_speedup =
            legacy_full_elapsed.as_secs_f64() / ui_full_elapsed.as_secs_f64().max(1e-9);
        let refresh_speedup =
            legacy_refresh_elapsed.as_secs_f64() / ui_refresh_elapsed.as_secs_f64().max(1e-9);
        println!(
            "5,000-note backlink benchmark:\n  worker full scan:   {worker_scan_elapsed:?}\n  UI apply full scan: {ui_full_elapsed:?} vs legacy {legacy_full_elapsed:?} ({full_speedup:.1}x speedup)\n  worker refresh:     {worker_refresh_elapsed:?}\n  UI apply refresh:   {ui_refresh_elapsed:?} vs legacy {legacy_refresh_elapsed:?} ({refresh_speedup:.1}x speedup)"
        );

        assert!(
            ui_full_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_full_scan exceeded 2 ms: {ui_full_elapsed:?}"
        );
        assert!(
            ui_refresh_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_file_refresh exceeded 2 ms: {ui_refresh_elapsed:?}"
        );
        assert!(
            full_speedup >= 10.0,
            "expected >= 10x full scan UI speedup, got {full_speedup:.1}x"
        );
        assert!(
            refresh_speedup >= 10.0,
            "expected >= 10x file refresh UI speedup, got {refresh_speedup:.1}x"
        );
    }
}
