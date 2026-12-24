#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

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
const MAX_WIKILINK_CANDIDATES: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceNote {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: PathBuf,
    pub(crate) relative_path: String,
    pub(crate) stem: String,
    pub(crate) relative_stem: String,
    pub(crate) stem_lower: String,
    pub(crate) relative_stem_lower: String,
    pub(crate) relative_path_lower: String,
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

#[derive(Clone, Debug)]
struct CachedWikiLinkCandidates {
    rev: u64,
    query: String,
    active_canonical: Option<PathBuf>,
    candidates: Arc<[WikiLinkCandidate]>,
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
    pub(crate) stem_counts: HashMap<String, usize>,
    pub(crate) outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    pub(crate) backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
    candidate_cache: RefCell<Option<CachedWikiLinkCandidates>>,
    #[cfg(test)]
    candidate_cache_misses: Cell<usize>,
}

fn increment_stem_count(stem_counts: &mut HashMap<String, usize>, stem_lower: &str) {
    if let Some(count) = stem_counts.get_mut(stem_lower) {
        *count += 1;
    } else {
        stem_counts.insert(stem_lower.to_owned(), 1);
    }
}

fn decrement_stem_count(stem_counts: &mut HashMap<String, usize>, stem_lower: &str) {
    if let Some(count) = stem_counts.get_mut(stem_lower) {
        if *count <= 1 {
            stem_counts.remove(stem_lower);
        } else {
            *count -= 1;
        }
    }
}

impl WorkspaceLinkIndex {
    pub(crate) fn clear_candidate_cache(&self) {
        self.candidate_cache.borrow_mut().take();
    }

    pub(crate) fn rebuild_stem_counts(&mut self) {
        self.stem_counts.clear();
        self.stem_counts.reserve(self.notes.len());
        for note in &self.notes {
            increment_stem_count(&mut self.stem_counts, &note.stem_lower);
        }
    }

    pub(crate) fn filtered_candidates(
        &self,
        query: &str,
        active_canonical: Option<&Path>,
    ) -> Arc<[WikiLinkCandidate]> {
        if let Some(cached) = self.candidate_cache.borrow().as_ref()
            && cached.rev == self.rev
            && cached.query == query
            && cached.active_canonical.as_deref() == active_canonical
        {
            return Arc::clone(&cached.candidates);
        }
        #[cfg(test)]
        self.candidate_cache_misses
            .set(self.candidate_cache_misses.get().saturating_add(1));

        let candidates: Arc<[WikiLinkCandidate]> = filter_wikilink_candidates_with_stem_counts(
            &self.notes,
            query,
            active_canonical,
            |stem_lower| self.stem_counts.get(stem_lower).copied().unwrap_or(0),
        )
        .into();
        *self.candidate_cache.borrow_mut() = Some(CachedWikiLinkCandidates {
            rev: self.rev,
            query: query.to_owned(),
            active_canonical: active_canonical.map(Path::to_path_buf),
            candidates: Arc::clone(&candidates),
        });
        candidates
    }

    #[cfg(test)]
    pub(crate) fn candidate_cache_misses(&self) -> usize {
        self.candidate_cache_misses.get()
    }

    pub(crate) fn reset_for_root(&mut self, root: Option<PathBuf>) {
        self.root = root;
        self.root_canonical = None;
        self.index_gen = self.index_gen.wrapping_add(1);
        self.loading = false;
        self.loaded = false;
        self.truncated = false;
        self.notes.clear();
        self.stem_counts.clear();
        self.outgoing.clear();
        self.backlinks.clear();
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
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
        self.clear_candidate_cache();
        self.index_gen
    }

    pub(crate) fn apply_full_scan(
        &mut self,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        truncated: bool,
    ) -> bool {
        if self.root.as_deref() != Some(root.as_path()) || self.index_gen != index_gen {
            return false;
        }
        self.root_canonical = root_canonical;
        self.loading = false;
        self.loaded = true;
        self.truncated = truncated;
        self.notes = notes;
        self.rebuild_stem_counts();
        self.outgoing = outgoing;
        self.rebuild_backlinks();
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
        true
    }

    pub(crate) fn apply_file_refresh(
        &mut self,
        root: &Path,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
    ) -> bool {
        if self.root.as_deref() != Some(root) || self.index_gen != index_gen {
            return false;
        }
        if let Some(removed) = removed_canonical {
            self.notes.retain(|n| {
                if n.canonical_path == removed {
                    decrement_stem_count(&mut self.stem_counts, &n.stem_lower);
                    false
                } else {
                    true
                }
            });
            self.outgoing.remove(&removed);
        }
        if let Some(note) = note {
            let canon = note.canonical_path.clone();
            if let Some(existing) = self.notes.iter_mut().find(|n| n.canonical_path == canon) {
                if existing.stem_lower != note.stem_lower {
                    decrement_stem_count(&mut self.stem_counts, &existing.stem_lower);
                    increment_stem_count(&mut self.stem_counts, &note.stem_lower);
                }
                *existing = note;
            } else {
                increment_stem_count(&mut self.stem_counts, &note.stem_lower);
                self.notes.push(note);
                sort_workspace_notes(&mut self.notes);
            }
            self.outgoing.insert(canon, links);
        }
        self.rebuild_backlinks();
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
        true
    }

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
            entries.sort_by(|a, b| {
                a.source_relative
                    .to_lowercase()
                    .cmp(&b.source_relative.to_lowercase())
                    .then_with(|| a.source_relative.cmp(&b.source_relative))
                    .then_with(|| a.line_number.cmp(&b.line_number))
                    .then_with(|| a.byte_offset.cmp(&b.byte_offset))
            });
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
    let stem_lower = stem.to_lowercase();
    let relative_stem_lower = relative_stem.to_lowercase();
    let relative_path_lower = relative_path.to_lowercase();
    WorkspaceNote {
        path,
        canonical_path,
        relative_path,
        stem,
        relative_stem,
        stem_lower,
        relative_stem_lower,
        relative_path_lower,
    }
}

fn sort_workspace_notes(notes: &mut [WorkspaceNote]) {
    notes.sort_by(|a, b| {
        a.relative_path_lower
            .cmp(&b.relative_path_lower)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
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
        truncated: bool,
    },
    FileRefresh {
        window_key: String,
        root: PathBuf,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
    },
}

enum LinkWorkerJob {
    FullScan(LinkIndexFullScanJob),
    RefreshFile(LinkIndexFileRefreshJob),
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
            LinkWorkerJob::FullScan(scan) => {
                // Drop any older pending jobs for this window.
                queue.retain(|existing| match existing {
                    LinkWorkerJob::FullScan(other) => other.window_key != scan.window_key,
                    LinkWorkerJob::RefreshFile(other) => other.window_key != scan.window_key,
                });
            }
            LinkWorkerJob::RefreshFile(rf) => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        LinkWorkerJob::RefreshFile(other)
                            if other.window_key == rf.window_key
                                && other.file_path == rf.file_path
                                && other.index_gen == rf.index_gen
                    )
                });
            }
        }
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        Some(execute_link_job(job))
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
}

impl LinkIndexWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn enqueue_full_scan(&mut self, job: LinkIndexFullScanJob) {
        self.worker.enqueue(LinkWorkerJob::FullScan(job));
    }

    pub(crate) fn enqueue_file_refresh(&mut self, job: LinkIndexFileRefreshJob) {
        self.worker.enqueue(LinkWorkerJob::RefreshFile(job));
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
}

fn execute_link_job(job: LinkWorkerJob) -> (LinkIndexResult, Option<rune::AppHandle<State>>) {
    match job {
        LinkWorkerJob::FullScan(scan) => {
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

            (
                LinkIndexResult::FullScan {
                    window_key: scan.window_key,
                    root: scan.root,
                    root_canonical,
                    index_gen: scan.index_gen,
                    notes,
                    outgoing,
                    truncated,
                },
                scan.wake_handle,
            )
        }
        LinkWorkerJob::RefreshFile(rf) => {
            let root_canonical = crate::windows::canonicalize_path(&rf.root);
            if !rf.file_path.is_file() || !is_markdown_file(&rf.file_path) {
                let removed = crate::windows::canonicalize_path(&rf.file_path)
                    .unwrap_or_else(|| rf.file_path.clone());
                return (
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: Some(removed),
                        links: Vec::new(),
                    },
                    rf.wake_handle,
                );
            }

            let Some(canon) = crate::windows::canonicalize_path(&rf.file_path) else {
                return (
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: None,
                        links: Vec::new(),
                    },
                    rf.wake_handle,
                );
            };
            if !is_within_root(&canon, root_canonical.as_deref()) {
                return (
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_canonical: None,
                        links: Vec::new(),
                    },
                    rf.wake_handle,
                );
            }
            let links = read_markdown_capped(&rf.file_path, rf.max_file_bytes)
                .map(|content| extract_links_from_markdown(&content))
                .unwrap_or_default();
            let note = build_workspace_note(&rf.root, rf.file_path, canon);
            (
                LinkIndexResult::FileRefresh {
                    window_key: rf.window_key,
                    root: rf.root,
                    index_gen: rf.index_gen,
                    note: Some(note),
                    removed_canonical: None,
                    links,
                },
                rf.wake_handle,
            )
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScoredWikiLinkCandidate<'a> {
    rank: u8,
    is_self: bool,
    stem_lower: &'a str,
    relative_path_lower: &'a str,
    note_idx: usize,
}

impl Ord for ScoredWikiLinkCandidate<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap, so ordering worse candidates as Greater
        // keeps the worst of the top-K at the root for O(1) rejection and
        // makes `into_sorted_vec()` return items in exact best-first order.
        self.rank
            .cmp(&other.rank)
            .then_with(|| self.is_self.cmp(&other.is_self))
            .then_with(|| self.stem_lower.cmp(other.stem_lower))
            .then_with(|| self.relative_path_lower.cmp(other.relative_path_lower))
            .then_with(|| self.note_idx.cmp(&other.note_idx))
    }
}

impl PartialOrd for ScoredWikiLinkCandidate<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
fn push_top_k_wikilink<'a>(
    heap: &mut BinaryHeap<ScoredWikiLinkCandidate<'a>>,
    item: ScoredWikiLinkCandidate<'a>,
) {
    if heap.len() < MAX_WIKILINK_CANDIDATES {
        heap.push(item);
    } else if let Some(mut worst) = heap.peek_mut()
        && item < *worst
    {
        *worst = item;
    }
}

fn filter_wikilink_candidates_with_stem_counts(
    notes: &[WorkspaceNote],
    query: &str,
    active_canonical: Option<&Path>,
    stem_count: impl Fn(&str) -> usize,
) -> Vec<WikiLinkCandidate> {
    let q = query.trim().to_lowercase();
    let mut top_k: BinaryHeap<ScoredWikiLinkCandidate<'_>> =
        BinaryHeap::with_capacity(MAX_WIKILINK_CANDIDATES);

    for (note_idx, note) in notes.iter().enumerate() {
        let rank = if q.is_empty() || note.stem_lower.starts_with(&q) {
            0
        } else if note.stem_lower.contains(&q) {
            1
        } else if note.relative_stem_lower.contains(&q) {
            2
        } else {
            continue;
        };
        let is_self = active_canonical.is_some_and(|p| p == note.canonical_path.as_path());
        push_top_k_wikilink(
            &mut top_k,
            ScoredWikiLinkCandidate {
                rank,
                is_self,
                stem_lower: note.stem_lower.as_str(),
                relative_path_lower: note.relative_path_lower.as_str(),
                note_idx,
            },
        );
    }

    top_k
        .into_sorted_vec()
        .into_iter()
        .map(|entry| {
            let note = &notes[entry.note_idx];
            let insert_target = if stem_count(&note.stem_lower) <= 1 {
                note.stem.clone()
            } else {
                note.relative_stem.clone()
            };
            WikiLinkCandidate {
                note: note.clone(),
                insert_target,
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn filter_wikilink_candidates(
    notes: &[WorkspaceNote],
    query: &str,
    active_canonical: Option<&Path>,
) -> Vec<WikiLinkCandidate> {
    let mut stem_counts: HashMap<&str, usize> = HashMap::with_capacity(notes.len());
    for note in notes {
        *stem_counts.entry(note.stem_lower.as_str()).or_insert(0) += 1;
    }
    filter_wikilink_candidates_with_stem_counts(notes, query, active_canonical, |stem_lower| {
        stem_counts.get(stem_lower).copied().unwrap_or(0)
    })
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
    let candidates = s
        .folder_tree
        .link_index
        .filtered_candidates(&query.query, doc.canonical_path());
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
    let candidates = s
        .folder_tree
        .link_index
        .filtered_candidates(&query.query, doc.canonical_path());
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
        for (idx, cand) in candidates.iter().enumerate() {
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
                truncated,
                ..
            } => {
                assert!(index.apply_full_scan(
                    res_root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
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
                ..
            } = res
            {
                assert!(index.apply_file_refresh(&r, index_gen, note, removed_canonical, links));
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
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/Project Plan.md"),
                PathBuf::from("/v/Project Plan.md"),
            ),
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/a/Dup.md"),
                PathBuf::from("/v/a/Dup.md"),
            ),
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/b/Dup.md"),
                PathBuf::from("/v/b/Dup.md"),
            ),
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
            LinkIndexResult::FullScan { window_key, notes, .. }
                if window_key == "primary" && notes.len() == 2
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
            LinkIndexResult::FileRefresh { window_key, links, .. }
                if window_key == "primary" && links.len() == 1
        ));
    }

    fn naive_filter_wikilink_candidates(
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
            .take(MAX_WIKILINK_CANDIDATES)
            .map(|(_, _, note, insert_target)| WikiLinkCandidate {
                note,
                insert_target,
            })
            .collect()
    }

    fn make_synthetic_notes(count: usize) -> Vec<WorkspaceNote> {
        let root = Path::new("/vault");
        let mut notes = Vec::with_capacity(count);
        for i in 0..count {
            let folder = match i % 5 {
                0 => "projects/alpha",
                1 => "notes/daily",
                2 => "archive/2026",
                3 => "sub/dup",
                _ => "misc",
            };
            let file_name = if i % 17 == 0 {
                format!("Shared_{}.md", i % 51)
            } else if i % 11 == 0 {
                format!("My_Note_{i:04}.md")
            } else {
                format!("Note_{i:04}.md")
            };
            let path = root.join(folder).join(file_name);
            notes.push(build_workspace_note(root, path.clone(), path));
        }
        sort_workspace_notes(&mut notes);
        notes
    }

    #[test]
    fn wikilink_top_50_filtering_matches_full_sort_parity() {
        let notes = make_synthetic_notes(180);
        let root = PathBuf::from("/vault");
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            notes.clone(),
            HashMap::new(),
            false,
        ));

        let active_a = notes[0].canonical_path.as_path();
        let active_b = notes[42].canonical_path.as_path();
        for query in [
            "",
            "note",
            "  NOTE_00 ",
            "shared",
            "alpha",
            "sub/dup",
            "zzz",
        ] {
            for active in [None, Some(active_a), Some(active_b)] {
                let expected = naive_filter_wikilink_candidates(&notes, query, active);
                let actual = index.filtered_candidates(query, active);
                assert_eq!(
                    actual.as_ref(),
                    expected.as_slice(),
                    "parity mismatch for query={query:?}, active={active:?}"
                );
                assert!(actual.len() <= MAX_WIKILINK_CANDIDATES);
            }
        }
    }

    #[test]
    fn wikilink_candidate_cache_hits_and_invalidates_on_mutations() {
        let root = PathBuf::from("/vault");
        let alpha = build_workspace_note(&root, root.join("Alpha.md"), root.join("Alpha.md"));
        let beta = build_workspace_note(&root, root.join("a/Beta.md"), root.join("a/Beta.md"));
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root.clone()),
            index_gen,
            vec![alpha.clone(), beta.clone()],
            HashMap::new(),
            false,
        ));
        assert_eq!(index.candidate_cache_misses(), 0);

        // First lookup populates cache; repeated lookup hits cache.
        let c1 = index.filtered_candidates("", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 1);
        assert_eq!(c1[0].note.stem, "Beta");
        assert_eq!(c1[0].insert_target, "Beta");
        assert_eq!(c1[1].note.stem, "Alpha"); // self-link sorted after peer of same rank

        let c2 = index.filtered_candidates("", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 1);
        assert_eq!(c1.as_ref(), c2.as_ref());

        // Switching active tab (different active_canonical) misses cache and re-sorts self-link.
        let c3 = index.filtered_candidates("", Some(&beta.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 2);
        assert_eq!(c3[0].note.stem, "Alpha");
        assert_eq!(c3[1].note.stem, "Beta");

        // Changing query misses cache.
        let c4 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 3);
        assert_eq!(c4.len(), 1);
        assert_eq!(c4[0].insert_target, "Beta");

        // apply_file_refresh adding a duplicate stem invalidates cache and updates stem_counts.
        let beta_dup = build_workspace_note(&root, root.join("b/Beta.md"), root.join("b/Beta.md"));
        assert!(index.apply_file_refresh(
            &root,
            index_gen,
            Some(beta_dup.clone()),
            None,
            Vec::new(),
        ));
        let c5 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 4);
        assert_eq!(c5.len(), 2);
        assert_eq!(c5[0].insert_target, "a/Beta");
        assert_eq!(c5[1].insert_target, "b/Beta");

        // apply_file_refresh removing the duplicate invalidates cache and restores short stem.
        assert!(index.apply_file_refresh(
            &root,
            index_gen,
            None,
            Some(beta_dup.canonical_path.clone()),
            Vec::new(),
        ));
        let c6 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 5);
        assert_eq!(c6.len(), 1);
        assert_eq!(c6[0].insert_target, "Beta");

        // apply_full_scan invalidates cache.
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root.clone()),
            index_gen,
            vec![alpha.clone()],
            HashMap::new(),
            false,
        ));
        let c7 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 6);
        assert!(c7.is_empty());

        // reset_for_root clears notes, stem_counts, and cache.
        index.reset_for_root(None);
        assert!(index.stem_counts.is_empty());
        let c8 = index.filtered_candidates("", None);
        assert_eq!(index.candidate_cache_misses(), 7);
        assert!(c8.is_empty());
    }

    #[test]
    fn wikilink_popup_and_overlay_share_cached_candidates() {
        let root = PathBuf::from("/vault");
        let doc_path = root.join("Index.md");
        let mut doc = OpenDocument::file_with_canonical_path(
            "See [[Al".to_owned(),
            doc_path.clone(),
            Some(doc_path.clone()),
            1.0,
        );
        doc.mode = DocumentMode::Source;
        doc.edit.text = "See [[Al".to_owned();
        let len = doc.edit.text.len();
        doc.edit.set_caret(len);
        doc.edit.focused = true;

        let mut state = State {
            tabs: vec![crate::app::Tab::document(1, doc)],
            active: 0,
            ..State::default()
        };
        state.folder_tree.root = Some(root.clone());
        let index_gen = state.folder_tree.link_index.mark_loading(root.clone());
        let alpha = build_workspace_note(&root, root.join("Alpha.md"), root.join("Alpha.md"));
        let alpine = build_workspace_note(&root, root.join("Alpine.md"), root.join("Alpine.md"));
        assert!(state.folder_tree.link_index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            vec![alpha, alpine],
            HashMap::new(),
            false,
        ));

        let popup = active_wikilink_popup(&state);
        assert_eq!(
            popup,
            Some(ActiveWikiLinkPopup {
                block_id: None,
                active_option: Some(0),
            })
        );
        assert_eq!(state.folder_tree.link_index.candidate_cache_misses(), 1);

        let kit = Kit::neutral(false);
        let mut overlays = Vec::new();
        wikilink_autocomplete_overlay(&state, &kit, &mut overlays);
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            state.folder_tree.link_index.candidate_cache_misses(),
            1,
            "overlay render in the same frame must reuse cached candidates"
        );
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn wikilink_5000_notes_benchmark() {
        let notes = make_synthetic_notes(MAX_LINK_INDEX_FILES);
        let root = PathBuf::from("/vault");
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            notes.clone(),
            HashMap::new(),
            false,
        ));
        let active = Some(notes[100].canonical_path.as_path());

        let iterations = 20;
        for query in ["", "note_4", "shared"] {
            let t0 = std::time::Instant::now();
            let mut baseline = Vec::new();
            for _ in 0..iterations {
                baseline = naive_filter_wikilink_candidates(&notes, query, active);
            }
            let baseline_avg = t0.elapsed() / iterations;

            let t1 = std::time::Instant::now();
            let mut optimized = Arc::from([]);
            for _ in 0..iterations {
                index.clear_candidate_cache();
                optimized = index.filtered_candidates(query, active);
            }
            let optimized_cold_avg = t1.elapsed() / iterations;

            let t2 = std::time::Instant::now();
            let mut cached = Arc::from([]);
            for _ in 0..iterations {
                cached = index.filtered_candidates(query, active);
            }
            let cached_avg = t2.elapsed() / iterations;

            assert_eq!(optimized.as_ref(), baseline.as_slice());
            assert_eq!(cached.as_ref(), baseline.as_slice());
            println!(
                "5000 notes query={query:?}: baseline={baseline_avg:?}, optimized_cold={optimized_cold_avg:?}, cached_hit={cached_avg:?}"
            );
            assert!(
                optimized_cold_avg < baseline_avg,
                "expected optimized cold scan ({optimized_cold_avg:?}) < baseline ({baseline_avg:?}) for query={query:?}"
            );
        }
    }
}
