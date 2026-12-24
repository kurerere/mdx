use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use pulldown_cmark::{Event, LinkType, Parser, Tag};

use crate::State;
use crate::doc_store::{ContentFingerprint, LineEnding};
use crate::document::DiskMetadata;
use crate::folder_tree::{is_markdown_file, scan_recursive_files};
use crate::rich_md::markdown_options;
use crate::wikilink::{
    WorkspaceNote, has_uri_scheme, is_safe_relative_target, is_within_root,
    split_target_and_heading, strip_markdown_ext,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenamedEntry {
    pub(crate) old_path: PathBuf,
    pub(crate) new_path: PathBuf,
    pub(crate) old_canonical: Option<PathBuf>,
    pub(crate) new_canonical: Option<PathBuf>,
    pub(crate) is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenamedFile {
    pub(crate) old_path: PathBuf,
    pub(crate) new_path: PathBuf,
    pub(crate) old_canonical: Option<PathBuf>,
    pub(crate) new_canonical: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkRewriteNoticeKind {
    InProgress,
    Completed { can_undo: bool },
    Undoing,
    Undone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRewriteNotice {
    pub(crate) message: String,
    pub(crate) kind: LinkRewriteNoticeKind,
}

impl LinkRewriteNotice {
    pub(crate) fn in_progress(message: String) -> Self {
        Self {
            message,
            kind: LinkRewriteNoticeKind::InProgress,
        }
    }

    pub(crate) fn completed(message: String, can_undo: bool) -> Self {
        Self {
            message,
            kind: LinkRewriteNoticeKind::Completed { can_undo },
        }
    }

    pub(crate) fn undoing(message: String) -> Self {
        Self {
            message,
            kind: LinkRewriteNoticeKind::Undoing,
        }
    }

    pub(crate) fn undone(message: String) -> Self {
        Self {
            message,
            kind: LinkRewriteNoticeKind::Undone,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRewriteFileSnapshot {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) original_bytes: Vec<u8>,
    pub(crate) rewritten_metadata: Option<DiskMetadata>,
    pub(crate) rewritten_fingerprint: ContentFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRewriteTabSnapshot {
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) was_clean: bool,
    pub(crate) after_edit_rev: u64,
    pub(crate) original_bytes: Option<Vec<u8>>,
    pub(crate) rewritten_metadata: Option<DiskMetadata>,
    pub(crate) rewritten_fingerprint: Option<ContentFingerprint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRewriteUndoBatch {
    pub(crate) batch_id: u64,
    pub(crate) root: PathBuf,
    pub(crate) closed_files: Vec<LinkRewriteFileSnapshot>,
    pub(crate) open_tabs: Vec<LinkRewriteTabSnapshot>,
}

impl LinkRewriteUndoBatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.closed_files.is_empty() && self.open_tabs.is_empty()
    }

    pub(crate) fn references_path(&self, path: &Path, canonical: Option<&Path>) -> bool {
        self.closed_files.iter().any(|f| {
            crate::windows::cached_paths_match(
                &f.path,
                f.canonical_path.as_deref(),
                path,
                canonical,
            )
        }) || self.open_tabs.iter().any(|t| {
            crate::windows::cached_paths_match(
                &t.path,
                t.canonical_path.as_deref(),
                path,
                canonical,
            )
        })
    }

    pub(crate) fn has_external_modification(&self, path: &Path) -> bool {
        let canonical = crate::windows::canonicalize_path(path);
        for f in &self.closed_files {
            if crate::windows::cached_paths_match(
                &f.path,
                f.canonical_path.as_deref(),
                path,
                canonical.as_deref(),
            ) && !can_safely_restore_snapshot(f)
            {
                return true;
            }
        }
        for t in &self.open_tabs {
            if t.was_clean
                && crate::windows::cached_paths_match(
                    &t.path,
                    t.canonical_path.as_deref(),
                    path,
                    canonical.as_deref(),
                )
                && let Some(expected_meta) = t.rewritten_metadata
                && DiskMetadata::read_path(&t.path) != Some(expected_meta)
            {
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OpenTabRewriteInput {
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) markdown_text: String,
    pub(crate) edit_rev: u64,
    pub(crate) is_dirty: bool,
    pub(crate) line_ending: LineEnding,
    pub(crate) disk_metadata: Option<DiskMetadata>,
}

#[derive(Clone, Debug)]
pub(crate) struct OpenTabRewriteOutput {
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) expected_edit_rev: u64,
    pub(crate) rewritten_markdown: String,
    pub(crate) links_updated: usize,
    pub(crate) original_bytes: Vec<u8>,
    pub(crate) expected_disk_metadata: Option<DiskMetadata>,
    pub(crate) source_old_path: PathBuf,
    pub(crate) source_new_path: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct CleanTabDiskWrite {
    pub(crate) tab_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) bytes: Vec<u8>,
    pub(crate) expected_disk_metadata: Option<DiskMetadata>,
}

pub(crate) struct LinkRewriteJobRequest {
    pub(crate) batch_id: u64,
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) entry: RenamedEntry,
    pub(crate) open_tabs: Vec<OpenTabRewriteInput>,
    pub(crate) max_files: usize,
    pub(crate) max_file_bytes: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct CleanTabsWriteJob {
    pub(crate) batch_id: u64,
    pub(crate) writes: Vec<CleanTabDiskWrite>,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct LinkRewriteUndoJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) closed_files: Vec<LinkRewriteFileSnapshot>,
    pub(crate) clean_open_tabs: Vec<(u64, LinkRewriteFileSnapshot)>,
    pub(crate) initial_restored: usize,
    pub(crate) initial_skipped: usize,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum LinkRewriteResult {
    RewriteCompleted {
        batch_id: u64,
        window_key: String,
        root: PathBuf,
        renamed_files: Vec<RenamedFile>,
        pre_rename_notes: Vec<WorkspaceNote>,
        post_rename_notes: Vec<WorkspaceNote>,
        closed_links_updated: usize,
        closed_files_updated: usize,
        closed_files_skipped: usize,
        closed_snapshots: Vec<LinkRewriteFileSnapshot>,
        open_tab_outputs: Vec<OpenTabRewriteOutput>,
    },
    CleanTabsWritten {
        batch_id: u64,
        written: Vec<(u64, DiskMetadata, ContentFingerprint)>,
    },
    UndoCompleted {
        window_key: String,
        root: PathBuf,
        restored_files: usize,
        skipped_files: usize,
        restored_open_tabs: Vec<(u64, DiskMetadata)>,
    },
}

enum LinkRewriteWorkerJob {
    Rewrite(LinkRewriteJobRequest),
    WriteCleanTabs(CleanTabsWriteJob),
    Undo(LinkRewriteUndoJob),
}

struct LinkRewriteWorkerInner {
    pending: VecDeque<LinkRewriteWorkerJob>,
    completed: VecDeque<LinkRewriteResult>,
    in_flight: bool,
    shutdown: bool,
    #[cfg(test)]
    jobs_completed: usize,
    #[cfg(test)]
    last_worker_thread_id: Option<std::thread::ThreadId>,
}

pub(crate) struct LinkRewriteWorker {
    shared: Arc<(Mutex<LinkRewriteWorkerInner>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Default for LinkRewriteWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkRewriteWorker {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(LinkRewriteWorkerInner {
                    pending: VecDeque::new(),
                    completed: VecDeque::new(),
                    in_flight: false,
                    shutdown: false,
                    #[cfg(test)]
                    jobs_completed: 0,
                    #[cfg(test)]
                    last_worker_thread_id: None,
                }),
                Condvar::new(),
            )),
            worker: None,
        }
    }

    pub(crate) fn enqueue_rewrite(&mut self, job: LinkRewriteJobRequest) {
        self.enqueue(LinkRewriteWorkerJob::Rewrite(job));
    }

    pub(crate) fn enqueue_clean_tabs_write(&mut self, job: CleanTabsWriteJob) {
        self.enqueue(LinkRewriteWorkerJob::WriteCleanTabs(job));
    }

    pub(crate) fn enqueue_undo(&mut self, job: LinkRewriteUndoJob) {
        self.enqueue(LinkRewriteWorkerJob::Undo(job));
    }

    fn enqueue(&mut self, job: LinkRewriteWorkerJob) {
        let mut fallback = None;
        {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.pending.push_back(job);
            if self.worker.is_none() {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name("mdx-link-rewrite".to_owned())
                    .spawn(move || link_rewrite_worker_loop(shared))
                {
                    Ok(handle) => {
                        self.worker = Some(handle);
                    }
                    Err(_) => {
                        fallback = inner.pending.pop_front();
                    }
                }
            }
            cvar.notify_all();
        }
        if let Some(job) = fallback {
            let (result, wake_handle) = execute_rewrite_job(job);
            {
                let (lock, cvar) = &*self.shared;
                let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
                inner.completed.push_back(result);
                #[cfg(test)]
                {
                    inner.jobs_completed += 1;
                    inner.last_worker_thread_id = Some(std::thread::current().id());
                }
                cvar.notify_all();
            }
            if let Some(handle) = wake_handle {
                handle.update_if(|s, tx| s.apply_completed_link_rewrites(tx));
            }
        }
    }

    pub(crate) fn drain_completed(&self) -> Vec<LinkRewriteResult> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.completed.drain(..).collect()
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight || !inner.pending.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        if self.worker.is_none() {
            return;
        }
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        while inner.in_flight || !inner.pending.is_empty() {
            inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_worker_thread_id
    }
}

impl Drop for LinkRewriteWorker {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown = true;
            inner.pending.clear();
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn link_rewrite_worker_loop(shared: Arc<(Mutex<LinkRewriteWorkerInner>, Condvar)>) {
    let (lock, cvar) = &*shared;
    loop {
        let job = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            while inner.pending.is_empty() && !inner.shutdown {
                inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
            if inner.shutdown {
                break;
            }
            let job = inner.pending.pop_front().expect("pending non-empty");
            inner.in_flight = true;
            job
        };

        let (result, wake_handle) = execute_rewrite_job(job);

        {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.in_flight = false;
            inner.completed.push_back(result);
            #[cfg(test)]
            {
                inner.jobs_completed += 1;
                inner.last_worker_thread_id = Some(std::thread::current().id());
            }
            cvar.notify_all();
        }
        if let Some(handle) = wake_handle {
            handle.update_if(|s, tx| s.apply_completed_link_rewrites(tx));
        }
    }
}

fn execute_rewrite_job(
    job: LinkRewriteWorkerJob,
) -> (LinkRewriteResult, Option<rune::AppHandle<State>>) {
    match job {
        LinkRewriteWorkerJob::Rewrite(req) => execute_rename_rewrite(req),
        LinkRewriteWorkerJob::WriteCleanTabs(job) => execute_clean_tabs_write(job),
        LinkRewriteWorkerJob::Undo(job) => execute_undo_rewrite(job),
    }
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

fn lexically_normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn path_key(path: &Path) -> PathBuf {
    let norm = lexically_normalize_path(path);
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        PathBuf::from(norm.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        norm
    }
}

fn compute_relative_path(from_dir: &Path, to_file: &Path) -> Option<String> {
    let from = lexically_normalize_path(from_dir);
    let to = lexically_normalize_path(to_file);
    let from_comps: Vec<Component<'_>> = from.components().collect();
    let to_comps: Vec<Component<'_>> = to.components().collect();

    // Ensure prefixes / roots match when absolute.
    let mut common = 0usize;
    while common < from_comps.len() && common < to_comps.len() {
        let same = match (from_comps[common], to_comps[common]) {
            (Component::Normal(a), Component::Normal(b)) => {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                {
                    a.to_string_lossy()
                        .eq_ignore_ascii_case(&b.to_string_lossy())
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    a == b
                }
            }
            (a, b) => a == b,
        };
        if !same {
            break;
        }
        common += 1;
    }

    // If paths have different roots/prefixes, cannot form a relative path.
    if common == 0 && (from.has_root() || to.has_root()) {
        return None;
    }

    let mut parts: Vec<String> = Vec::new();
    for comp in &from_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            parts.push("..".to_owned());
        }
    }
    for comp in &to_comps[common..] {
        if let Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn percent_decode_basic(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_spaces(path: &str) -> String {
    if path.contains(' ') {
        path.replace(' ', "%20")
    } else {
        path.to_owned()
    }
}

pub(crate) fn encode_with_line_ending(text: &str, line_ending: LineEnding) -> Vec<u8> {
    match line_ending {
        LineEnding::Lf => text.as_bytes().to_vec(),
        LineEnding::CrLf => text.replace('\n', "\r\n").into_bytes(),
    }
}

pub(crate) fn collect_renamed_files(
    entry: &RenamedEntry,
    root_canonical: Option<&Path>,
    max_files: usize,
) -> Vec<RenamedFile> {
    if !entry.is_dir {
        if !is_markdown_file(&entry.old_path) && !is_markdown_file(&entry.new_path) {
            return Vec::new();
        }
        if let Some(new_canon) = entry.new_canonical.as_deref()
            && !is_within_root(new_canon, root_canonical)
        {
            return Vec::new();
        }
        return vec![RenamedFile {
            old_path: entry.old_path.clone(),
            new_path: entry.new_path.clone(),
            old_canonical: entry.old_canonical.clone(),
            new_canonical: entry.new_canonical.clone(),
        }];
    }

    let mut out = Vec::new();
    let Ok(outcome) = scan_recursive_files(&entry.new_path, false, max_files) else {
        return out;
    };
    for file in outcome.files {
        if !file.is_markdown {
            continue;
        }
        let is_symlink =
            std::fs::symlink_metadata(&file.path).is_ok_and(|meta| meta.file_type().is_symlink());
        let Some(new_canon) = (if is_symlink {
            crate::windows::canonicalize_path(&file.path)
        } else {
            file.canonical_path
                .or_else(|| crate::windows::canonicalize_path(&file.path))
        }) else {
            continue;
        };
        if !is_within_root(&new_canon, root_canonical) {
            continue;
        }
        let Ok(rel) = file.path.strip_prefix(&entry.new_path) else {
            continue;
        };
        let old_path = entry.old_path.join(rel);
        let old_canonical = entry.old_canonical.as_ref().map(|oc| oc.join(rel));
        out.push(RenamedFile {
            old_path,
            new_path: file.path,
            old_canonical,
            new_canonical: Some(new_canon),
        });
    }
    out
}

fn find_inline_link_dest_range(
    source: &str,
    link_range: std::ops::Range<usize>,
) -> Option<(usize, usize, bool)> {
    let bytes = source.as_bytes();
    let end = link_range.end.min(bytes.len());
    let mut i = link_range.start;
    if i >= end || bytes[i] != b'[' {
        return None;
    }

    // Match the closing `]` of the link label, respecting escapes, code spans, and nested brackets.
    let mut depth = 1usize;
    i += 1;
    while i < end {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'`' => {
                let tick_start = i;
                while i < end && bytes[i] == b'`' {
                    i += 1;
                }
                let tick_len = i - tick_start;
                while i < end {
                    if bytes[i] == b'`' {
                        let close_start = i;
                        while i < end && bytes[i] == b'`' {
                            i += 1;
                        }
                        if i - close_start == tick_len {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if i + 1 >= end || bytes[i] != b']' || bytes[i + 1] != b'(' {
        return None;
    }

    i += 2;
    while i < end && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    if i >= end {
        return None;
    }

    if bytes[i] == b'<' {
        let dest_start = i + 1;
        let mut j = dest_start;
        while j < end {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j] == b'>' {
                return Some((dest_start, j, true));
            }
            j += 1;
        }
        None
    } else {
        let dest_start = i;
        let mut j = dest_start;
        let mut paren_depth = 0usize;
        while j < end {
            match bytes[j] {
                b'\\' => {
                    j += 2;
                    continue;
                }
                b' ' | b'\t' | b'\n' | b'\r' => break,
                b'(' => paren_depth += 1,
                b')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                }
                _ => {}
            }
            j += 1;
        }
        Some((dest_start, j, false))
    }
}

fn find_wikilink_target_range(
    source: &str,
    link_range: std::ops::Range<usize>,
) -> Option<(usize, usize)> {
    let slice = source.get(link_range.clone())?;
    if !slice.starts_with("[[") || !slice.ends_with("]]") || slice.len() < 4 {
        return None;
    }
    let inner_start = link_range.start + 2;
    let inner_end = link_range.end - 2;
    let inner = &source[inner_start..inner_end];
    let target_with_heading = match inner.find('|') {
        Some(pipe) => &inner[..pipe],
        None => inner,
    };
    let target_only = match target_with_heading.find('#') {
        Some(hash) => &target_with_heading[..hash],
        None => target_with_heading,
    };
    let leading_ws = target_only.len() - target_only.trim_start().len();
    let trimmed = target_only.trim();
    if trimmed.is_empty() {
        return None;
    }
    let start = inner_start + leading_ws;
    let end = start + trimmed.len();
    Some((start, end))
}

fn resolve_wikilink_pre_rename<'a>(
    raw_target: &str,
    source_old_dir: Option<&Path>,
    workspace_root: &Path,
    pre_rename_notes: &'a [WorkspaceNote],
    pre_by_path: &HashMap<PathBuf, usize>,
) -> Option<&'a WorkspaceNote> {
    let (target_part, _heading) = split_target_and_heading(raw_target);
    if target_part.is_empty() || !is_safe_relative_target(target_part) {
        return None;
    }

    let lookup_in_dir = |dir: &Path| -> Option<&'a WorkspaceNote> {
        let rel = Path::new(target_part);
        let mut candidates = Vec::with_capacity(4);
        if is_markdown_file(rel) {
            candidates.push(dir.join(rel));
        } else {
            candidates.push(dir.join(format!("{target_part}.md")));
            candidates.push(dir.join(format!("{target_part}.markdown")));
            candidates.push(dir.join(format!("{target_part}.mdx")));
            candidates.push(dir.join(rel));
        }
        for cand in candidates {
            if let Some(&idx) = pre_by_path.get(&path_key(&cand)) {
                return pre_rename_notes.get(idx);
            }
        }
        None
    };

    // 1. Source document directory
    if let Some(dir) = source_old_dir
        && let Some(found) = lookup_in_dir(dir)
    {
        return Some(found);
    }

    // 2. Workspace root directory
    if let Some(found) = lookup_in_dir(workspace_root) {
        return Some(found);
    }

    // 3. Workspace note index lookup (exact relative_stem, case-insensitive relative_stem,
    //    exact stem, case-insensitive stem).
    let normalized = strip_markdown_ext(&target_part.replace('\\', "/"));
    let normalized_lower = normalized.to_lowercase();
    pre_rename_notes
        .iter()
        .find(|n| n.relative_stem == normalized)
        .or_else(|| {
            pre_rename_notes
                .iter()
                .find(|n| n.relative_stem.to_lowercase() == normalized_lower)
        })
        .or_else(|| pre_rename_notes.iter().find(|n| n.stem == normalized))
        .or_else(|| {
            pre_rename_notes
                .iter()
                .find(|n| n.stem.to_lowercase() == normalized_lower)
        })
}

fn format_new_wikilink_target(
    old_target: &str,
    new_note: &WorkspaceNote,
    source_new_dir: Option<&Path>,
    workspace_root: &Path,
    post_rename_notes: &[WorkspaceNote],
) -> String {
    let had_path_sep = old_target.contains('/') || old_target.contains('\\');
    let had_ext = is_markdown_file(Path::new(old_target));
    let use_backslash = old_target.contains('\\') && !old_target.contains('/');

    let formatted = if had_path_sep {
        if had_ext {
            new_note.relative_path.clone()
        } else {
            new_note.relative_stem.clone()
        }
    } else {
        // Bare stem or filename (e.g. `Note` or `Note.md`).
        // Prefer bare stem unless another note in the workspace shares the same stem
        // and this note is not resolved directly from `source_new_dir` or `workspace_root`.
        let new_stem_lower = new_note.stem.to_lowercase();
        let stem_count = post_rename_notes
            .iter()
            .filter(|n| n.stem.to_lowercase() == new_stem_lower)
            .count();
        let in_source_dir = source_new_dir.is_some_and(|dir| {
            new_note
                .path
                .parent()
                .is_some_and(|p| path_key(p) == path_key(dir))
        });
        let in_root_dir = new_note
            .path
            .parent()
            .is_some_and(|p| path_key(p) == path_key(workspace_root));

        if stem_count <= 1 || in_source_dir || in_root_dir {
            if had_ext {
                new_note
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| new_note.relative_path.clone())
            } else {
                new_note.stem.clone()
            }
        } else if had_ext {
            new_note.relative_path.clone()
        } else {
            new_note.relative_stem.clone()
        }
    };

    if use_backslash {
        formatted.replace('/', "\\")
    } else {
        formatted
    }
}

pub(crate) fn rewrite_markdown_links(
    source: &str,
    source_old_path: &Path,
    source_new_path: &Path,
    workspace_root: &Path,
    pre_rename_notes: &[WorkspaceNote],
    post_rename_notes: &[WorkspaceNote],
    renamed_files: &[RenamedFile],
) -> (String, usize) {
    if source.is_empty() || !source.contains('[') || renamed_files.is_empty() {
        return (source.to_owned(), 0);
    }

    let pre_by_path: HashMap<PathBuf, usize> = pre_rename_notes
        .iter()
        .enumerate()
        .map(|(i, n)| (path_key(&n.path), i))
        .collect();

    let post_by_path: HashMap<PathBuf, &WorkspaceNote> = post_rename_notes
        .iter()
        .map(|n| (path_key(&n.path), n))
        .collect();

    let mut renamed_by_old: HashMap<PathBuf, &RenamedFile> = HashMap::new();
    for rf in renamed_files {
        renamed_by_old.insert(path_key(&rf.old_path), rf);
        if let Some(oc) = rf.old_canonical.as_deref() {
            renamed_by_old.insert(path_key(oc), rf);
        }
    }

    let source_old_dir = source_old_path.parent();
    let source_new_dir = source_new_path.parent();

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let parser = Parser::new_ext(source, markdown_options()).into_offset_iter();

    for (event, range) in parser {
        let Event::Start(Tag::Link { link_type, .. }) = event else {
            continue;
        };

        match link_type {
            LinkType::WikiLink { .. } => {
                let Some((t_start, t_end)) = find_wikilink_target_range(source, range) else {
                    continue;
                };
                let old_target = &source[t_start..t_end];
                let Some(pre_note) = resolve_wikilink_pre_rename(
                    old_target,
                    source_old_dir,
                    workspace_root,
                    pre_rename_notes,
                    &pre_by_path,
                ) else {
                    continue;
                };
                let Some(renamed) = renamed_by_old
                    .get(&path_key(&pre_note.path))
                    .or_else(|| renamed_by_old.get(&path_key(&pre_note.canonical_path)))
                    .copied()
                else {
                    continue;
                };
                let new_note_owned;
                let new_note = match post_by_path.get(&path_key(&renamed.new_path)) {
                    Some(n) => *n,
                    None => {
                        new_note_owned = build_workspace_note(
                            workspace_root,
                            renamed.new_path.clone(),
                            renamed
                                .new_canonical
                                .clone()
                                .unwrap_or_else(|| renamed.new_path.clone()),
                        );
                        &new_note_owned
                    }
                };
                let new_target = format_new_wikilink_target(
                    old_target,
                    new_note,
                    source_new_dir,
                    workspace_root,
                    post_rename_notes,
                );
                if new_target != old_target {
                    edits.push((t_start, t_end, new_target));
                }
            }
            LinkType::Inline => {
                let Some((d_start, d_end, angle_bracketed)) =
                    find_inline_link_dest_range(source, range)
                else {
                    continue;
                };
                let raw_dest = &source[d_start..d_end];
                if raw_dest.is_empty()
                    || raw_dest.bytes().any(|b| b.is_ascii_control())
                    || has_uri_scheme(raw_dest)
                {
                    continue;
                }
                let path_end_rel = raw_dest.find(['?', '#']).unwrap_or(raw_dest.len());
                let raw_path_part = &raw_dest[..path_end_rel];
                if raw_path_part.is_empty()
                    || raw_path_part.starts_with('/')
                    || raw_path_part.starts_with('\\')
                {
                    continue;
                }
                let decoded_path = percent_decode_basic(raw_path_part);
                let rel_path = Path::new(&decoded_path);
                if rel_path.is_absolute() || !is_markdown_file(rel_path) {
                    continue;
                }
                let Some(old_dir) = source_old_dir else {
                    continue;
                };
                let resolved_old = lexically_normalize_path(&old_dir.join(rel_path));
                let Some(renamed) = renamed_by_old.get(&path_key(&resolved_old)).copied() else {
                    continue;
                };
                let Some(new_dir) = source_new_dir else {
                    continue;
                };
                let Some(mut new_rel) = compute_relative_path(new_dir, &renamed.new_path) else {
                    continue;
                };
                if raw_path_part.starts_with("./")
                    && !new_rel.starts_with("../")
                    && !new_rel.starts_with("./")
                {
                    new_rel = format!("./{new_rel}");
                }
                if !angle_bracketed {
                    new_rel = percent_encode_spaces(&new_rel);
                }
                if new_rel != raw_path_part {
                    edits.push((d_start, d_start + path_end_rel, new_rel));
                }
            }
            _ => {}
        }
    }

    if edits.is_empty() {
        return (source.to_owned(), 0);
    }

    edits.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::with_capacity(source.len() + 64);
    let mut cursor = 0usize;
    let mut applied = 0usize;
    for (start, end, replacement) in edits {
        if start < cursor || end > source.len() {
            continue;
        }
        out.push_str(&source[cursor..start]);
        out.push_str(&replacement);
        cursor = end;
        applied += 1;
    }
    out.push_str(&source[cursor..]);
    (out, applied)
}

fn build_pre_and_post_notes(
    root: &Path,
    post_notes: Vec<WorkspaceNote>,
    renamed_files: &[RenamedFile],
) -> (Vec<WorkspaceNote>, Vec<WorkspaceNote>) {
    let mut renamed_by_new: HashMap<PathBuf, &RenamedFile> = HashMap::new();
    for rf in renamed_files {
        renamed_by_new.insert(path_key(&rf.new_path), rf);
        if let Some(nc) = rf.new_canonical.as_deref() {
            renamed_by_new.insert(path_key(nc), rf);
        }
    }

    let mut pre_notes: Vec<WorkspaceNote> = Vec::with_capacity(post_notes.len());
    for note in &post_notes {
        if let Some(rf) = renamed_by_new
            .get(&path_key(&note.path))
            .or_else(|| renamed_by_new.get(&path_key(&note.canonical_path)))
            .copied()
        {
            let old_canon = rf
                .old_canonical
                .clone()
                .unwrap_or_else(|| rf.old_path.clone());
            pre_notes.push(build_workspace_note(root, rf.old_path.clone(), old_canon));
        } else {
            pre_notes.push(note.clone());
        }
    }
    sort_workspace_notes(&mut pre_notes);
    (pre_notes, post_notes)
}

fn execute_rename_rewrite(
    req: LinkRewriteJobRequest,
) -> (LinkRewriteResult, Option<rune::AppHandle<State>>) {
    let root_canonical = crate::windows::canonicalize_path(&req.root);
    let renamed_files = collect_renamed_files(&req.entry, root_canonical.as_deref(), req.max_files);

    if renamed_files.is_empty() {
        return (
            LinkRewriteResult::RewriteCompleted {
                batch_id: req.batch_id,
                window_key: req.window_key,
                root: req.root,
                renamed_files,
                pre_rename_notes: Vec::new(),
                post_rename_notes: Vec::new(),
                closed_links_updated: 0,
                closed_files_updated: 0,
                closed_files_skipped: 0,
                closed_snapshots: Vec::new(),
                open_tab_outputs: Vec::new(),
            },
            req.wake_handle,
        );
    }

    // Scan workspace Markdown files respecting MAX_LINK_INDEX_FILES and root bounds.
    let mut post_notes = Vec::new();
    if let Ok(outcome) = scan_recursive_files(&req.root, false, req.max_files) {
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
            post_notes.push(build_workspace_note(&req.root, file.path, canon));
        }
        sort_workspace_notes(&mut post_notes);
    }

    let (pre_notes, post_notes) = build_pre_and_post_notes(&req.root, post_notes, &renamed_files);

    let mut renamed_by_new: HashMap<PathBuf, &RenamedFile> = HashMap::new();
    for rf in &renamed_files {
        renamed_by_new.insert(path_key(&rf.new_path), rf);
        if let Some(nc) = rf.new_canonical.as_deref() {
            renamed_by_new.insert(path_key(nc), rf);
        }
    }

    // Build exclusion set for open tabs so closed-file disk writes never touch them.
    let mut open_tab_keys: HashSet<PathBuf> = HashSet::new();
    for tab in &req.open_tabs {
        open_tab_keys.insert(path_key(&tab.path));
        if let Some(canon) = tab.canonical_path.as_deref() {
            open_tab_keys.insert(path_key(canon));
        }
    }

    let mut closed_links_updated = 0usize;
    let mut closed_files_updated = 0usize;
    let mut closed_files_skipped = 0usize;
    let mut closed_snapshots = Vec::new();

    for note in &post_notes {
        if open_tab_keys.contains(&path_key(&note.path))
            || open_tab_keys.contains(&path_key(&note.canonical_path))
        {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&note.path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > req.max_file_bytes {
            continue;
        }
        let pre_read_meta = DiskMetadata::from_fs(&meta);
        let Ok(raw_bytes) = std::fs::read(&note.path) else {
            continue;
        };
        let Ok(content) = String::from_utf8(raw_bytes.clone()) else {
            // Skip binary / non-UTF-8 files.
            continue;
        };

        let source_old_path = renamed_by_new
            .get(&path_key(&note.path))
            .or_else(|| renamed_by_new.get(&path_key(&note.canonical_path)))
            .map_or(note.path.as_path(), |rf| rf.old_path.as_path());

        let (rewritten, count) = rewrite_markdown_links(
            &content,
            source_old_path,
            &note.path,
            &req.root,
            &pre_notes,
            &post_notes,
            &renamed_files,
        );
        if count == 0 || rewritten == content {
            continue;
        }

        // Verify modification time / size did not change concurrently before writing back.
        let current_meta = DiskMetadata::read_path(&note.path);
        if current_meta != Some(pre_read_meta) {
            closed_files_skipped += 1;
            continue;
        }

        let rewritten_bytes = rewritten.as_bytes();
        match crate::session::write_atomic_bytes(&note.path, rewritten_bytes) {
            Ok(()) => {
                let rewritten_meta = DiskMetadata::read_path(&note.path);
                let rewritten_fp = ContentFingerprint::of_bytes(rewritten_bytes);
                closed_links_updated += count;
                closed_files_updated += 1;
                closed_snapshots.push(LinkRewriteFileSnapshot {
                    path: note.path.clone(),
                    canonical_path: Some(note.canonical_path.clone()),
                    original_bytes: raw_bytes,
                    rewritten_metadata: rewritten_meta,
                    rewritten_fingerprint: rewritten_fp,
                });
            }
            Err(_) => {
                closed_files_skipped += 1;
            }
        }
    }

    // Compute rewrites for open tabs (without writing them to disk on this pass).
    let mut open_tab_outputs = Vec::new();
    for tab in req.open_tabs {
        let source_old_path = renamed_by_new
            .get(&path_key(&tab.path))
            .or_else(|| {
                tab.canonical_path
                    .as_deref()
                    .and_then(|c| renamed_by_new.get(&path_key(c)))
            })
            .map_or_else(|| tab.path.clone(), |rf| rf.old_path.clone());

        let (rewritten, count) = rewrite_markdown_links(
            &tab.markdown_text,
            &source_old_path,
            &tab.path,
            &req.root,
            &pre_notes,
            &post_notes,
            &renamed_files,
        );
        if count == 0 || rewritten == tab.markdown_text {
            continue;
        }

        let original_bytes = if !tab.is_dirty {
            std::fs::read(&tab.path)
                .unwrap_or_else(|_| encode_with_line_ending(&tab.markdown_text, tab.line_ending))
        } else {
            Vec::new()
        };

        open_tab_outputs.push(OpenTabRewriteOutput {
            tab_id: tab.tab_id,
            path: tab.path.clone(),
            canonical_path: tab.canonical_path,
            expected_edit_rev: tab.edit_rev,
            rewritten_markdown: rewritten,
            links_updated: count,
            original_bytes,
            expected_disk_metadata: tab.disk_metadata,
            source_old_path,
            source_new_path: tab.path,
        });
    }

    (
        LinkRewriteResult::RewriteCompleted {
            batch_id: req.batch_id,
            window_key: req.window_key,
            root: req.root,
            renamed_files,
            pre_rename_notes: pre_notes,
            post_rename_notes: post_notes,
            closed_links_updated,
            closed_files_updated,
            closed_files_skipped,
            closed_snapshots,
            open_tab_outputs,
        },
        req.wake_handle,
    )
}

fn execute_clean_tabs_write(
    job: CleanTabsWriteJob,
) -> (LinkRewriteResult, Option<rune::AppHandle<State>>) {
    let mut written = Vec::new();
    for item in job.writes {
        if let Some(expected) = item.expected_disk_metadata {
            let current = DiskMetadata::read_path(&item.path);
            if current != Some(expected) {
                continue;
            }
        }
        if crate::session::write_atomic_bytes(&item.path, &item.bytes).is_ok()
            && let Some(meta) = DiskMetadata::read_path(&item.path)
        {
            let fp = ContentFingerprint::of_bytes(&item.bytes);
            written.push((item.tab_id, meta, fp));
        }
    }
    (
        LinkRewriteResult::CleanTabsWritten {
            batch_id: job.batch_id,
            written,
        },
        job.wake_handle,
    )
}

fn can_safely_restore_snapshot(snap: &LinkRewriteFileSnapshot) -> bool {
    let current_meta = DiskMetadata::read_path(&snap.path);
    if let (Some(expected), Some(actual)) = (snap.rewritten_metadata, current_meta)
        && expected == actual
    {
        return true;
    }
    // Fall back to content hash match if mtime granularity differs.
    if let Ok(bytes) = std::fs::read(&snap.path) {
        return ContentFingerprint::of_bytes(&bytes) == snap.rewritten_fingerprint;
    }
    false
}

fn execute_undo_rewrite(
    job: LinkRewriteUndoJob,
) -> (LinkRewriteResult, Option<rune::AppHandle<State>>) {
    let mut restored_files = job.initial_restored;
    let mut skipped_files = job.initial_skipped;
    let mut restored_open_tabs = Vec::new();

    for snap in job.closed_files {
        if !can_safely_restore_snapshot(&snap) {
            skipped_files += 1;
            continue;
        }
        if crate::session::write_atomic_bytes(&snap.path, &snap.original_bytes).is_ok() {
            restored_files += 1;
        } else {
            skipped_files += 1;
        }
    }

    for (tab_id, snap) in job.clean_open_tabs {
        if !can_safely_restore_snapshot(&snap) {
            skipped_files += 1;
            continue;
        }
        if crate::session::write_atomic_bytes(&snap.path, &snap.original_bytes).is_ok() {
            restored_files += 1;
            if let Some(meta) = DiskMetadata::read_path(&snap.path) {
                restored_open_tabs.push((tab_id, meta));
            }
        } else {
            skipped_files += 1;
        }
    }

    (
        LinkRewriteResult::UndoCompleted {
            window_key: job.window_key,
            root: job.root,
            restored_files,
            skipped_files,
            restored_open_tabs,
        },
        job.wake_handle,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_note(root: &Path, rel: &str) -> WorkspaceNote {
        let path = root.join(rel);
        build_workspace_note(root, path.clone(), path)
    }

    #[test]
    fn rewrites_wikilinks_and_relative_md_links_preserving_aliases_anchors_and_code() {
        let root = Path::new("/vault");
        let old_note = root.join("Note.md");
        let new_note = root.join("Renamed.md");
        let other = root.join("Index.md");
        let renamed = vec![RenamedFile {
            old_path: old_note.clone(),
            new_path: new_note.clone(),
            old_canonical: Some(old_note.clone()),
            new_canonical: Some(new_note.clone()),
        }];
        let pre_notes = vec![make_note(root, "Index.md"), make_note(root, "Note.md")];
        let post_notes = vec![make_note(root, "Index.md"), make_note(root, "Renamed.md")];

        let src = "\
See [[Note]], [[Note|My Alias]], [[Note#Section 1]], [[Note#Sec|Custom]], [[Note.md]].
Also [link](Note.md), [dot](./Note.md#top), [query](Note.md?x=1).
Inline code `[[Note]]` and `[x](Note.md)` stay untouched.

```markdown
[[Note]]
[code](Note.md)
```
";
        let (out, count) =
            rewrite_markdown_links(src, &other, &other, root, &pre_notes, &post_notes, &renamed);
        assert_eq!(count, 8);
        assert!(out.contains("[[Renamed]]"));
        assert!(out.contains("[[Renamed|My Alias]]"));
        assert!(out.contains("[[Renamed#Section 1]]"));
        assert!(out.contains("[[Renamed#Sec|Custom]]"));
        assert!(out.contains("[[Renamed.md]]"));
        assert!(out.contains("[link](Renamed.md)"));
        assert!(out.contains("[dot](./Renamed.md#top)"));
        assert!(out.contains("[query](Renamed.md?x=1)"));
        assert!(out.contains("`[[Note]]`"));
        assert!(out.contains("`[x](Note.md)`"));
        assert!(out.contains("```markdown\n[[Note]]\n[code](Note.md)\n```"));
    }

    #[test]
    fn rewrites_folder_rename_for_descendants_and_keeps_internal_sibling_links() {
        let root = Path::new("/vault");
        let renamed = vec![
            RenamedFile {
                old_path: root.join("docs/intro.md"),
                new_path: root.join("guides/intro.md"),
                old_canonical: Some(root.join("docs/intro.md")),
                new_canonical: Some(root.join("guides/intro.md")),
            },
            RenamedFile {
                old_path: root.join("docs/api.md"),
                new_path: root.join("guides/api.md"),
                old_canonical: Some(root.join("docs/api.md")),
                new_canonical: Some(root.join("guides/api.md")),
            },
        ];
        let pre_notes = vec![
            make_note(root, "index.md"),
            make_note(root, "docs/intro.md"),
            make_note(root, "docs/api.md"),
        ];
        let post_notes = vec![
            make_note(root, "index.md"),
            make_note(root, "guides/intro.md"),
            make_note(root, "guides/api.md"),
        ];

        let index_src = "See [[docs/intro]], [[docs/api|API]], [Intro](./docs/intro.md), [API](docs/api.md#auth).";
        let (index_out, count) = rewrite_markdown_links(
            index_src,
            &root.join("index.md"),
            &root.join("index.md"),
            root,
            &pre_notes,
            &post_notes,
            &renamed,
        );
        assert_eq!(count, 4);
        assert_eq!(
            index_out,
            "See [[guides/intro]], [[guides/api|API]], [Intro](./guides/intro.md), [API](guides/api.md#auth)."
        );

        // Inside the renamed folder: sibling relative link stays unchanged, path-qualified wikilink updates.
        let intro_src = "Sibling [API](api.md) and qualified [[docs/api]].";
        let (intro_out, intro_count) = rewrite_markdown_links(
            intro_src,
            &root.join("docs/intro.md"),
            &root.join("guides/intro.md"),
            root,
            &pre_notes,
            &post_notes,
            &renamed,
        );
        assert_eq!(intro_count, 1);
        assert_eq!(
            intro_out,
            "Sibling [API](api.md) and qualified [[guides/api]]."
        );
    }

    #[test]
    fn disambiguates_bare_wikilink_when_new_stem_collides() {
        let root = Path::new("/vault");
        let renamed = vec![RenamedFile {
            old_path: root.join("a/Old.md"),
            new_path: root.join("a/Shared.md"),
            old_canonical: Some(root.join("a/Old.md")),
            new_canonical: Some(root.join("a/Shared.md")),
        }];
        let pre_notes = vec![
            make_note(root, "index.md"),
            make_note(root, "a/Old.md"),
            make_note(root, "b/Shared.md"),
        ];
        let post_notes = vec![
            make_note(root, "index.md"),
            make_note(root, "a/Shared.md"),
            make_note(root, "b/Shared.md"),
        ];

        let (out, count) = rewrite_markdown_links(
            "See [[Old]]",
            &root.join("index.md"),
            &root.join("index.md"),
            root,
            &pre_notes,
            &post_notes,
            &renamed,
        );
        assert_eq!(count, 1);
        assert_eq!(out, "See [[a/Shared]]");
    }

    #[test]
    fn handles_spaces_and_angle_brackets_in_relative_md_links() {
        let root = Path::new("/vault");
        let renamed = vec![RenamedFile {
            old_path: root.join("My Note.md"),
            new_path: root.join("New Note.md"),
            old_canonical: Some(root.join("My Note.md")),
            new_canonical: Some(root.join("New Note.md")),
        }];
        let pre_notes = vec![make_note(root, "index.md"), make_note(root, "My Note.md")];
        let post_notes = vec![make_note(root, "index.md"), make_note(root, "New Note.md")];

        let src = "[enc](My%20Note.md) and [ang](<My Note.md>)";
        let (out, count) = rewrite_markdown_links(
            src,
            &root.join("index.md"),
            &root.join("index.md"),
            root,
            &pre_notes,
            &post_notes,
            &renamed,
        );
        assert_eq!(count, 2);
        assert_eq!(out, "[enc](New%20Note.md) and [ang](<New Note.md>)");
    }
}
