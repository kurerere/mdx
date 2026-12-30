use std::borrow::Cow;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use rune::TextEdit;

use crate::app::State;
use crate::doc_store::FingerprintSnapshot;
use crate::find_replace::{PreparedQuery, RegexError};
use crate::folder_tree::{is_hidden_name, is_markdown_file};
use crate::wikilink::{
    IndexedTagCandidate, extract_tags_from_markdown, normalize_tag_name, tag_matches_filter,
};

pub(crate) const WORKSPACE_SEARCH_DEBOUNCE_SECS: f64 = 0.15;
pub(crate) const MAX_SEARCH_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const MAX_TOTAL_MATCHES: usize = 10_000;
const RESULT_BATCH_FILES: usize = 16;
const RESULT_BATCH_INTERVAL_MS: u128 = 50;
const MAX_SNIPPET_CHARS: usize = 120;
const SNIPPET_LEADING_CONTEXT_CHARS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSearchMatch {
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) byte_end: usize,
    pub(crate) snippet: String,
    pub(crate) snippet_match_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSearchFileGroup {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) display_path: String,
    pub(crate) matches: Vec<WorkspaceSearchMatch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlatSearchRowKind {
    FileHeader { group_idx: usize },
    Match { group_idx: usize, match_idx: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlatSearchRow {
    pub(crate) key: String,
    pub(crate) kind: FlatSearchRowKind,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceSearchState {
    pub(crate) query: TextEdit,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) use_regex: bool,
    pub(crate) regex_error: Option<RegexError>,
    pub(crate) debounce_at: Option<f64>,
    pub(crate) active_gen: u64,
    pub(crate) cancel_token: Arc<AtomicU64>,
    pub(crate) groups: Vec<WorkspaceSearchFileGroup>,
    pub(crate) collapsed_files: BTreeSet<PathBuf>,
    pub(crate) flat_rows: Vec<FlatSearchRow>,
    pub(crate) total_matches: usize,
    pub(crate) total_files_matched: usize,
    pub(crate) files_scanned: usize,
    pub(crate) truncated: bool,
    pub(crate) scanning: bool,
    pub(crate) results_rev: u64,
    pub(crate) searched_root: Option<PathBuf>,
}

impl Default for WorkspaceSearchState {
    fn default() -> Self {
        Self {
            query: TextEdit::default(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            regex_error: None,
            debounce_at: None,
            active_gen: 0,
            cancel_token: Arc::new(AtomicU64::new(0)),
            groups: Vec::new(),
            collapsed_files: BTreeSet::new(),
            flat_rows: Vec::new(),
            total_matches: 0,
            total_files_matched: 0,
            files_scanned: 0,
            truncated: false,
            scanning: false,
            results_rev: 0,
            searched_root: None,
        }
    }
}

impl WorkspaceSearchState {
    pub(crate) fn next_generation(&mut self) -> u64 {
        self.active_gen = self.active_gen.wrapping_add(1);
        if self.active_gen == 0 {
            self.active_gen = 1;
        }
        self.cancel_token.store(self.active_gen, Ordering::SeqCst);
        self.active_gen
    }

    pub(crate) fn cancel_active(&mut self) {
        self.debounce_at = None;
        let _ = self.next_generation();
        self.scanning = false;
    }

    pub(crate) fn clear_results(&mut self) {
        self.cancel_active();
        self.regex_error = None;
        self.groups.clear();
        self.collapsed_files.clear();
        self.flat_rows.clear();
        self.total_matches = 0;
        self.total_files_matched = 0;
        self.files_scanned = 0;
        self.truncated = false;
        self.searched_root = None;
        self.results_rev = self.results_rev.wrapping_add(1);
    }

    pub(crate) fn begin_scan(&mut self, root: PathBuf) -> u64 {
        self.debounce_at = None;
        let generation = self.next_generation();
        self.regex_error = None;
        self.groups.clear();
        self.flat_rows.clear();
        self.total_matches = 0;
        self.total_files_matched = 0;
        self.files_scanned = 0;
        self.truncated = false;
        self.scanning = true;
        self.searched_root = Some(root);
        self.results_rev = self.results_rev.wrapping_add(1);
        generation
    }

    pub(crate) fn toggle_file_collapsed(&mut self, path: &Path) {
        if !self.collapsed_files.remove(path) {
            self.collapsed_files.insert(path.to_path_buf());
        }
        self.rebuild_flat_rows();
    }

    pub(crate) fn is_file_collapsed(&self, path: &Path) -> bool {
        self.collapsed_files.contains(path)
    }

    pub(crate) fn apply_update(&mut self, update: WorkspaceSearchUpdate) -> bool {
        if update.generation != self.active_gen {
            return false;
        }
        match update.kind {
            WorkspaceSearchUpdateKind::Batch {
                groups,
                files_scanned,
            } => {
                self.files_scanned = self.files_scanned.max(files_scanned);
                if !groups.is_empty() {
                    let start_group_idx = self.groups.len();
                    self.groups.reserve(groups.len());
                    for group in groups {
                        self.total_matches += group.matches.len();
                        self.total_files_matched += 1;
                        self.groups.push(group);
                    }
                    self.append_flat_rows_for_groups(start_group_idx..self.groups.len());
                }
                self.results_rev = self.results_rev.wrapping_add(1);
            }
            WorkspaceSearchUpdateKind::Finished {
                groups,
                files_scanned,
                truncated,
                regex_error,
            } => {
                self.files_scanned = self.files_scanned.max(files_scanned);
                self.truncated = truncated;
                self.regex_error = regex_error;
                self.scanning = false;
                if !groups.is_empty() {
                    let start_group_idx = self.groups.len();
                    self.groups.reserve(groups.len());
                    for group in groups {
                        self.total_matches += group.matches.len();
                        self.total_files_matched += 1;
                        self.groups.push(group);
                    }
                    self.append_flat_rows_for_groups(start_group_idx..self.groups.len());
                }
                self.results_rev = self.results_rev.wrapping_add(1);
            }
        }
        true
    }

    pub(crate) fn rebuild_flat_rows(&mut self) {
        self.flat_rows.clear();
        self.append_flat_rows_for_groups(0..self.groups.len());
        self.results_rev = self.results_rev.wrapping_add(1);
    }

    fn append_flat_rows_for_groups(&mut self, group_range: Range<usize>) {
        if group_range.is_empty() {
            return;
        }
        let incoming_rows: usize = self.groups[group_range.clone()]
            .iter()
            .map(|group| {
                if self.collapsed_files.contains(&group.path) {
                    1
                } else {
                    1 + group.matches.len()
                }
            })
            .sum();
        self.flat_rows.reserve(incoming_rows);
        for group_idx in group_range {
            let group = &self.groups[group_idx];
            let path_key = group.path.to_string_lossy();
            self.flat_rows.push(FlatSearchRow {
                key: format!("search-file-{group_idx}-{path_key}"),
                kind: FlatSearchRowKind::FileHeader { group_idx },
            });
            if !self.collapsed_files.contains(&group.path) {
                for (match_idx, m) in group.matches.iter().enumerate() {
                    self.flat_rows.push(FlatSearchRow {
                        key: format!(
                            "search-match-{group_idx}-{match_idx}-{}-{}",
                            m.line_number, m.byte_offset
                        ),
                        kind: FlatSearchRowKind::Match {
                            group_idx,
                            match_idx,
                        },
                    });
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedWorkspaceQuery {
    pub(crate) tag_filters: Vec<String>,
    pub(crate) has_invalid_tag: bool,
    pub(crate) text_query: String,
}

pub(crate) fn parse_workspace_search_query(raw: &str) -> ParsedWorkspaceQuery {
    // Fast path: plain text / regex queries without a `:` cannot contain `tag:`.
    if !raw.contains(':') {
        return ParsedWorkspaceQuery {
            tag_filters: Vec::new(),
            has_invalid_tag: false,
            text_query: raw.to_owned(),
        };
    }

    let mut tag_filters = Vec::new();
    let mut has_invalid_tag = false;
    let mut saw_tag_operator = false;
    let mut kept_parts: Vec<&str> = Vec::new();

    for token in raw.split_whitespace() {
        if token.len() >= 4 && token[..4].eq_ignore_ascii_case("tag:") {
            saw_tag_operator = true;
            let raw_tag = &token[4..];
            if let Some((norm, _)) = normalize_tag_name(raw_tag) {
                if !tag_filters.contains(&norm) {
                    tag_filters.push(norm);
                }
            } else {
                has_invalid_tag = true;
            }
        } else {
            kept_parts.push(token);
        }
    }

    if !saw_tag_operator {
        return ParsedWorkspaceQuery {
            tag_filters: Vec::new(),
            has_invalid_tag: false,
            text_query: raw.to_owned(),
        };
    }

    ParsedWorkspaceQuery {
        tag_filters,
        has_invalid_tag,
        text_query: kept_parts.join(" "),
    }
}

pub(crate) struct WorkspaceSearchJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) query: String,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) use_regex: bool,
    pub(crate) show_all_files: bool,
    pub(crate) generation: u64,
    pub(crate) cancel_token: Arc<AtomicU64>,
    pub(crate) dirty_buffers: HashMap<PathBuf, Arc<FingerprintSnapshot>>,
    pub(crate) indexed_tag_candidates: Option<Vec<IndexedTagCandidate>>,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum WorkspaceSearchUpdateKind {
    Batch {
        groups: Vec<WorkspaceSearchFileGroup>,
        files_scanned: usize,
    },
    Finished {
        groups: Vec<WorkspaceSearchFileGroup>,
        files_scanned: usize,
        truncated: bool,
        regex_error: Option<RegexError>,
    },
}

pub(crate) struct WorkspaceSearchUpdate {
    pub(crate) window_key: String,
    pub(crate) generation: u64,
    pub(crate) kind: WorkspaceSearchUpdateKind,
}

struct WorkspaceSearchWorkerInner {
    pending: Option<WorkspaceSearchJob>,
    completed: VecDeque<WorkspaceSearchUpdate>,
    in_flight: bool,
    shutdown: bool,
    #[cfg(test)]
    jobs_completed: usize,
    #[cfg(test)]
    last_worker_thread_id: Option<std::thread::ThreadId>,
    #[cfg(test)]
    per_file_delay: Option<std::time::Duration>,
    #[cfg(test)]
    last_canonicalize_calls: usize,
    #[cfg(test)]
    last_walked_directories: usize,
}

pub(crate) struct WorkspaceSearchWorker {
    shared: Arc<(Mutex<WorkspaceSearchWorkerInner>, Condvar)>,
    shutdown_flag: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    force_spawn_failure: bool,
}

impl Default for WorkspaceSearchWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSearchWorker {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(WorkspaceSearchWorkerInner {
                    pending: None,
                    completed: VecDeque::new(),
                    in_flight: false,
                    shutdown: false,
                    #[cfg(test)]
                    jobs_completed: 0,
                    #[cfg(test)]
                    last_worker_thread_id: None,
                    #[cfg(test)]
                    per_file_delay: None,
                    #[cfg(test)]
                    last_canonicalize_calls: 0,
                    #[cfg(test)]
                    last_walked_directories: 0,
                }),
                Condvar::new(),
            )),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
            #[cfg(test)]
            force_spawn_failure: false,
        }
    }

    pub(crate) fn enqueue(&mut self, job: WorkspaceSearchJob) {
        let mut fallback = None;
        {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            // Latest-wins queue: a newer search supersedes any queued job.
            inner.pending = Some(job);
            if self.worker.is_none() {
                let shared = Arc::clone(&self.shared);
                let shutdown_flag = Arc::clone(&self.shutdown_flag);
                #[cfg(test)]
                let fail = self.force_spawn_failure;
                #[cfg(not(test))]
                let fail = false;
                let spawned = if fail {
                    Err(std::io::Error::other("forced spawn failure"))
                } else {
                    std::thread::Builder::new()
                        .name("mdx-workspace-search".to_owned())
                        .spawn(move || workspace_search_worker_loop(shared, shutdown_flag))
                };
                match spawned {
                    Ok(handle) => self.worker = Some(handle),
                    Err(_) => fallback = inner.pending.take(),
                }
            }
            cvar.notify_all();
        }
        if let Some(job) = fallback {
            let shared = Arc::clone(&self.shared);
            let shutdown_flag = Arc::clone(&self.shutdown_flag);
            execute_workspace_search_job(job, &shared, &shutdown_flag, None);
            let (lock, cvar) = &*self.shared;
            #[cfg(test)]
            {
                let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
                inner.jobs_completed += 1;
                inner.last_worker_thread_id = Some(std::thread::current().id());
            }
            #[cfg(not(test))]
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            cvar.notify_all();
        }
    }

    pub(crate) fn drain_completed(&self) -> Vec<WorkspaceSearchUpdate> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.completed.drain(..).collect()
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight || inner.pending.is_some()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        if self.worker.is_none() {
            return;
        }
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        while inner.in_flight || inner.pending.is_some() {
            inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(test)]
    pub(crate) fn set_per_file_delay(&self, delay: Option<std::time::Duration>) {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .per_file_delay = delay;
    }

    #[cfg(test)]
    pub(crate) fn jobs_completed(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs_completed
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_worker_thread_id
    }

    #[cfg(test)]
    pub(crate) fn last_canonicalize_calls(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_canonicalize_calls
    }

    #[cfg(test)]
    pub(crate) fn last_walked_directories(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_walked_directories
    }
}

impl Drop for WorkspaceSearchWorker {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        let Some(handle) = self.worker.take() else {
            return;
        };
        {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown = true;
            inner.pending = None;
            cvar.notify_all();
        }
        let _ = handle.join();
    }
}

fn workspace_search_worker_loop(
    shared: Arc<(Mutex<WorkspaceSearchWorkerInner>, Condvar)>,
    shutdown_flag: Arc<AtomicBool>,
) {
    let (lock, cvar) = &*shared;
    loop {
        #[cfg(test)]
        let mut per_file_delay = None;
        #[cfg(not(test))]
        let per_file_delay: Option<std::time::Duration> = None;

        let job = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if inner.shutdown {
                    break None;
                }
                if let Some(job) = inner.pending.take() {
                    inner.in_flight = true;
                    #[cfg(test)]
                    {
                        per_file_delay = inner.per_file_delay;
                    }
                    break Some(job);
                }
                inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(job) = job else {
            break;
        };
        execute_workspace_search_job(job, &shared, &shutdown_flag, per_file_delay);
        {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.in_flight = false;
            #[cfg(test)]
            {
                inner.jobs_completed += 1;
                inner.last_worker_thread_id = Some(std::thread::current().id());
            }
            if inner.pending.is_none() {
                cvar.notify_all();
            }
        }
    }
}

fn is_cancelled(job: &WorkspaceSearchJob, shutdown_flag: &AtomicBool) -> bool {
    shutdown_flag.load(Ordering::Relaxed)
        || job.cancel_token.load(Ordering::Relaxed) != job.generation
}

fn push_update_and_wake(
    shared: &Arc<(Mutex<WorkspaceSearchWorkerInner>, Condvar)>,
    update: WorkspaceSearchUpdate,
    wake_handle: Option<&rune::AppHandle<State>>,
) {
    {
        let (lock, _) = &**shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.completed.push_back(update);
    }
    if let Some(handle) = wake_handle {
        handle.update_if(|s, _| s.apply_completed_workspace_search());
    }
}

fn execute_workspace_search_job(
    job: WorkspaceSearchJob,
    shared: &Arc<(Mutex<WorkspaceSearchWorkerInner>, Condvar)>,
    shutdown_flag: &AtomicBool,
    per_file_delay: Option<std::time::Duration>,
) {
    if is_cancelled(&job, shutdown_flag) {
        return;
    }

    let parsed = parse_workspace_search_query(&job.query);
    if parsed.has_invalid_tag {
        push_update_and_wake(
            shared,
            WorkspaceSearchUpdate {
                window_key: job.window_key.clone(),
                generation: job.generation,
                kind: WorkspaceSearchUpdateKind::Finished {
                    groups: Vec::new(),
                    files_scanned: 0,
                    truncated: false,
                    regex_error: None,
                },
            },
            job.wake_handle.as_ref(),
        );
        return;
    }

    let prepared = if parsed.text_query.is_empty() {
        None
    } else {
        let p = PreparedQuery::new(
            &parsed.text_query,
            job.case_sensitive,
            job.whole_word,
            job.use_regex,
        );
        if let Some(err) = p.regex_error() {
            push_update_and_wake(
                shared,
                WorkspaceSearchUpdate {
                    window_key: job.window_key.clone(),
                    generation: job.generation,
                    kind: WorkspaceSearchUpdateKind::Finished {
                        groups: Vec::new(),
                        files_scanned: 0,
                        truncated: false,
                        regex_error: Some(err.clone()),
                    },
                },
                job.wake_handle.as_ref(),
            );
            return;
        }
        if p.is_empty() { None } else { Some(p) }
    };

    if prepared.is_none() && parsed.tag_filters.is_empty() {
        push_update_and_wake(
            shared,
            WorkspaceSearchUpdate {
                window_key: job.window_key.clone(),
                generation: job.generation,
                kind: WorkspaceSearchUpdateKind::Finished {
                    groups: Vec::new(),
                    files_scanned: 0,
                    truncated: false,
                    regex_error: None,
                },
            },
            job.wake_handle.as_ref(),
        );
        return;
    }

    let mut ctx = WalkContext {
        job: &job,
        prepared: prepared.as_ref(),
        tag_filters: &parsed.tag_filters,
        shared,
        shutdown_flag,
        per_file_delay,
        ancestor_canonicals: HashSet::new(),
        pending_batch: Vec::new(),
        last_flush: Instant::now(),
        files_scanned: 0,
        total_matches: 0,
        truncated: false,
        #[cfg(test)]
        canonicalize_calls: 0,
        #[cfg(test)]
        walked_directories: 0,
    };

    let root_canon = ctx.canonicalize(&job.root).ok();
    if let Some(ref c) = root_canon {
        ctx.ancestor_canonicals.insert(c.clone());
    }

    let mut candidates = if !parsed.tag_filters.is_empty()
        && let Some(indexed_candidates) = job.indexed_tag_candidates.as_deref()
    {
        collect_indexed_tag_candidates(
            indexed_candidates,
            &job.root,
            root_canon.as_deref(),
            &mut ctx,
        )
    } else {
        let mut candidates = Vec::new();
        collect_walk_candidates(
            &job.root,
            root_canon.as_deref(),
            &job.root,
            root_canon.as_deref(),
            &mut ctx,
            &mut candidates,
        );
        candidates
    };
    candidates.sort_by(compare_walk_order);
    let mut seen = HashSet::new();
    for candidate in candidates {
        if ctx.should_stop() {
            break;
        }
        let key = candidate
            .canonical_path
            .clone()
            .unwrap_or_else(|| candidate.path.clone());
        if !seen.insert(key) {
            continue;
        }
        search_file(&candidate.path, candidate.canonical_path, &mut ctx);
    }

    #[cfg(test)]
    {
        let (lock, _) = &**shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_canonicalize_calls = ctx.canonicalize_calls;
        inner.last_walked_directories = ctx.walked_directories;
    }

    if is_cancelled(&job, shutdown_flag) {
        return;
    }

    let remaining = std::mem::take(&mut ctx.pending_batch);
    push_update_and_wake(
        shared,
        WorkspaceSearchUpdate {
            window_key: job.window_key.clone(),
            generation: job.generation,
            kind: WorkspaceSearchUpdateKind::Finished {
                groups: remaining,
                files_scanned: ctx.files_scanned,
                truncated: ctx.truncated,
                regex_error: None,
            },
        },
        job.wake_handle.as_ref(),
    );
}

struct WalkContext<'a> {
    job: &'a WorkspaceSearchJob,
    prepared: Option<&'a PreparedQuery>,
    tag_filters: &'a [String],
    shared: &'a Arc<(Mutex<WorkspaceSearchWorkerInner>, Condvar)>,
    shutdown_flag: &'a AtomicBool,
    per_file_delay: Option<std::time::Duration>,
    ancestor_canonicals: HashSet<PathBuf>,
    pending_batch: Vec<WorkspaceSearchFileGroup>,
    last_flush: Instant,
    files_scanned: usize,
    total_matches: usize,
    truncated: bool,
    #[cfg(test)]
    canonicalize_calls: usize,
    #[cfg(test)]
    walked_directories: usize,
}

impl WalkContext<'_> {
    fn canonicalize(&mut self, path: &Path) -> std::io::Result<PathBuf> {
        #[cfg(test)]
        {
            self.canonicalize_calls += 1;
        }
        std::fs::canonicalize(path)
    }

    fn should_stop(&self) -> bool {
        self.truncated || is_cancelled(self.job, self.shutdown_flag)
    }

    fn maybe_flush_batch(&mut self) {
        if self.pending_batch.is_empty() {
            return;
        }
        if self.pending_batch.len() >= RESULT_BATCH_FILES
            || self.last_flush.elapsed().as_millis() >= RESULT_BATCH_INTERVAL_MS
        {
            let groups = std::mem::take(&mut self.pending_batch);
            self.last_flush = Instant::now();
            push_update_and_wake(
                self.shared,
                WorkspaceSearchUpdate {
                    window_key: self.job.window_key.clone(),
                    generation: self.job.generation,
                    kind: WorkspaceSearchUpdateKind::Batch {
                        groups,
                        files_scanned: self.files_scanned,
                    },
                },
                self.job.wake_handle.as_ref(),
            );
        }
    }
}

struct WalkEntry {
    path: PathBuf,
    file_name: OsString,
    name: String,
    is_dir: bool,
    is_symlink: bool,
}

struct SearchCandidate {
    path: PathBuf,
    canonical_path: Option<PathBuf>,
    segments: Vec<String>,
    segments_lower: Vec<String>,
}

fn relative_candidate_segments(
    rel: &Path,
    show_all_files: bool,
) -> Option<(Vec<String>, Vec<String>)> {
    let mut segments = Vec::new();
    let mut segments_lower = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(os) => {
                let seg = os.to_string_lossy().into_owned();
                if !show_all_files && is_hidden_name(&seg) {
                    return None;
                }
                segments_lower.push(seg.to_lowercase());
                segments.push(seg);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some((segments, segments_lower))
}

fn normalize_search_candidate(
    root: &Path,
    root_canon: Option<&Path>,
    path: &Path,
    canonical_path: Option<&Path>,
    show_all_files: bool,
) -> Option<SearchCandidate> {
    let canonical_rel = canonical_path
        .and_then(|canonical| root_canon.and_then(|rc| canonical.strip_prefix(rc).ok()));
    let raw_rel = path
        .strip_prefix(root)
        .ok()
        .or_else(|| root_canon.and_then(|rc| path.strip_prefix(rc).ok()));

    let mut forms: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(crel) = canonical_rel {
        let real = root.join(crel);
        if is_markdown_file(&real) {
            forms.push((crel.to_path_buf(), real));
        }
    }
    if let Some(rrel) = raw_rel {
        let display = if path.starts_with(root) {
            path.to_path_buf()
        } else {
            root.join(rrel)
        };
        if is_markdown_file(&display) {
            forms.push((rrel.to_path_buf(), display));
        }
    }
    for (rel, display_path) in forms {
        if let Some((segments, segments_lower)) = relative_candidate_segments(&rel, show_all_files)
        {
            return Some(SearchCandidate {
                path: display_path,
                canonical_path: canonical_path.map(Path::to_path_buf),
                segments,
                segments_lower,
            });
        }
    }
    None
}

fn compare_walk_order(a: &SearchCandidate, b: &SearchCandidate) -> CmpOrdering {
    let min_len = a.segments.len().min(b.segments.len());
    for i in 0..min_len {
        let a_is_dir = i + 1 < a.segments.len();
        let b_is_dir = i + 1 < b.segments.len();
        let ord = a_is_dir
            .cmp(&b_is_dir)
            .then_with(|| a.segments_lower[i].cmp(&b.segments_lower[i]))
            .then_with(|| a.segments[i].cmp(&b.segments[i]));
        if ord != CmpOrdering::Equal {
            return ord;
        }
    }
    a.segments.len().cmp(&b.segments.len())
}

fn path_has_symlink_component(root: &Path, rel: &Path) -> bool {
    let mut current = root.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(os) = comp {
            current.push(os);
            if std::fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink()) {
                return true;
            }
        }
    }
    false
}

fn collect_walk_candidates(
    dir: &Path,
    dir_canonical: Option<&Path>,
    root: &Path,
    root_canon: Option<&Path>,
    ctx: &mut WalkContext<'_>,
    out: &mut Vec<SearchCandidate>,
) {
    if ctx.should_stop() {
        return;
    }
    #[cfg(test)]
    {
        ctx.walked_directories += 1;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };

    let mut entries = Vec::new();
    for item in read_dir {
        if ctx.should_stop() {
            return;
        }
        let Ok(entry) = item else {
            continue;
        };
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().into_owned();
        if !ctx.job.show_all_files && is_hidden_name(&name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let is_symlink = ft.is_symlink();
        let is_dir = if is_symlink {
            match std::fs::metadata(&path) {
                Ok(meta) => meta.is_dir(),
                Err(_) => continue, // Broken symlink
            }
        } else {
            ft.is_dir()
        };
        entries.push(WalkEntry {
            path,
            file_name,
            name,
            is_dir,
            is_symlink,
        });
    }

    // Sort files before directories (or deterministically by lowercase name) so root files appear first.
    entries.sort_by(|a, b| {
        a.is_dir
            .cmp(&b.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    for entry in entries {
        if ctx.should_stop() {
            return;
        }
        if entry.is_dir {
            let child_canon = if entry.is_symlink {
                ctx.canonicalize(&entry.path).ok()
            } else {
                dir_canonical.map(|c| c.join(&entry.file_name))
            };
            if let Some(ref c) = child_canon
                && ctx.ancestor_canonicals.contains(c)
            {
                // Skip symlink cycle back to an ancestor directory.
                continue;
            }
            let inserted = child_canon
                .as_ref()
                .is_some_and(|c| ctx.ancestor_canonicals.insert(c.clone()));
            collect_walk_candidates(
                &entry.path,
                child_canon.as_deref(),
                root,
                root_canon,
                ctx,
                out,
            );
            if inserted && let Some(ref c) = child_canon {
                ctx.ancestor_canonicals.remove(c);
            }
        } else if is_markdown_file(&entry.path) {
            let canonical_path = if entry.is_symlink {
                ctx.canonicalize(&entry.path).ok()
            } else {
                dir_canonical
                    .map(|c| c.join(&entry.file_name))
                    .or_else(|| ctx.canonicalize(&entry.path).ok())
            };
            if let Some(candidate) = normalize_search_candidate(
                root,
                root_canon,
                &entry.path,
                canonical_path.as_deref(),
                ctx.job.show_all_files,
            ) {
                out.push(candidate);
            }
        }
    }
}

fn collect_indexed_tag_candidates(
    indexed_candidates: &[IndexedTagCandidate],
    root: &Path,
    root_canon: Option<&Path>,
    ctx: &mut WalkContext<'_>,
) -> Vec<SearchCandidate> {
    if ctx.should_stop() {
        return Vec::new();
    }

    let show_all_files = ctx.job.show_all_files;
    let mut candidates = Vec::with_capacity(indexed_candidates.len() + ctx.job.dirty_buffers.len());

    for cand in indexed_candidates {
        if ctx.should_stop() {
            return Vec::new();
        }
        if let Some(candidate) = normalize_search_candidate(
            root,
            root_canon,
            &cand.path,
            Some(cand.canonical_path.as_path()),
            show_all_files,
        ) {
            candidates.push(candidate);
        }
    }

    if !ctx.job.dirty_buffers.is_empty() {
        // Sort dirty buffer keys deterministically, preferring paths already rooted under `root`.
        let mut dirty_paths: Vec<&PathBuf> = ctx.job.dirty_buffers.keys().collect();
        dirty_paths.sort_by(|a, b| {
            let a_in_root = a.starts_with(root);
            let b_in_root = b.starts_with(root);
            b_in_root.cmp(&a_in_root).then_with(|| a.cmp(b))
        });

        for dirty_path in dirty_paths {
            if ctx.should_stop() {
                return Vec::new();
            }
            let (raw_rel, canonical_path) = if let Ok(rel) = dirty_path.strip_prefix(root) {
                let canonical = if path_has_symlink_component(root, rel) {
                    ctx.canonicalize(dirty_path).ok()
                } else {
                    root_canon.map(|rc| rc.join(rel))
                };
                (rel.to_path_buf(), canonical)
            } else if let Some(rel) = root_canon.and_then(|rc| dirty_path.strip_prefix(rc).ok()) {
                (rel.to_path_buf(), Some(dirty_path.clone()))
            } else {
                continue;
            };
            let raw_path = root.join(&raw_rel);
            if !std::fs::metadata(&raw_path).is_ok_and(|meta| meta.is_file()) {
                continue;
            }
            if let Some(candidate) = normalize_search_candidate(
                root,
                root_canon,
                &raw_path,
                canonical_path.as_deref(),
                show_all_files,
            ) {
                candidates.push(candidate);
            }
        }
    }

    candidates
}

fn search_file(path: &Path, canonical_path: Option<PathBuf>, ctx: &mut WalkContext<'_>) {
    if ctx.should_stop() {
        return;
    }
    if let Some(delay) = ctx.per_file_delay {
        std::thread::sleep(delay);
        if ctx.should_stop() {
            return;
        }
    }

    let dirty_snapshot = ctx.job.dirty_buffers.get(path).or_else(|| {
        canonical_path
            .as_ref()
            .and_then(|c| ctx.job.dirty_buffers.get(c))
    });

    let buffer: Cow<'_, str> = if let Some(snapshot) = dirty_snapshot {
        let text = snapshot.markdown_text();
        if text.len() as u64 > MAX_SEARCH_FILE_BYTES {
            return;
        }
        text
    } else {
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        if !meta.is_file() || meta.len() > MAX_SEARCH_FILE_BYTES {
            return;
        }
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        if bytes.len() as u64 > MAX_SEARCH_FILE_BYTES || bytes.contains(&0) {
            return;
        }
        let Ok(s) = String::from_utf8(bytes) else {
            return;
        };
        Cow::Owned(s)
    };
    let text: &str = buffer.as_ref();

    ctx.files_scanned += 1;

    let raw_matches: Vec<Range<usize>> = if !ctx.tag_filters.is_empty() {
        let tags = extract_tags_from_markdown(text);
        let all_match = ctx.tag_filters.iter().all(|filter| {
            tags.iter()
                .any(|occ| tag_matches_filter(&occ.normalized, filter))
        });
        if !all_match {
            return;
        }
        if let Some(prepared) = ctx.prepared {
            prepared.find_matches(text)
        } else {
            tags.iter()
                .filter(|occ| {
                    ctx.tag_filters
                        .iter()
                        .any(|filter| tag_matches_filter(&occ.normalized, filter))
                })
                .map(|occ| occ.byte_offset..occ.byte_end)
                .collect()
        }
    } else if let Some(prepared) = ctx.prepared {
        prepared.find_matches(text)
    } else {
        return;
    };

    if raw_matches.is_empty() {
        return;
    }

    let remaining_budget = MAX_TOTAL_MATCHES.saturating_sub(ctx.total_matches);
    if remaining_budget == 0 {
        ctx.truncated = true;
        return;
    }

    let take_count = raw_matches.len().min(remaining_budget);
    if raw_matches.len() > remaining_budget {
        ctx.truncated = true;
    }

    let matches = build_file_matches(text, &raw_matches[..take_count]);
    if matches.is_empty() {
        return;
    }

    ctx.total_matches += matches.len();
    let display_path = format_relative_path(&ctx.job.root, path);
    ctx.pending_batch.push(WorkspaceSearchFileGroup {
        path: path.to_path_buf(),
        canonical_path,
        display_path,
        matches,
    });
    ctx.maybe_flush_batch();
}

pub(crate) fn format_relative_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts = Vec::new();
    for comp in rel.components() {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    if parts.is_empty() {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    } else {
        parts.join("/")
    }
}

pub(crate) fn build_file_matches(text: &str, ranges: &[Range<usize>]) -> Vec<WorkspaceSearchMatch> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(ranges.len());
    let mut current_line = 1usize;
    let mut last_counted_offset = 0usize;

    for range in ranges {
        if range.start > text.len()
            || range.end > text.len()
            || range.start >= range.end
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            continue;
        }
        if range.start > last_counted_offset {
            current_line += bytes[last_counted_offset..range.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            last_counted_offset = range.start;
        }

        let line_start = bytes[..range.start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |nl| nl + 1);
        let raw_line_end = bytes[range.start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |rel| range.start + rel);
        let line_end = if raw_line_end > line_start && bytes[raw_line_end - 1] == b'\r' {
            raw_line_end - 1
        } else {
            raw_line_end
        };

        let line = &text[line_start..line_end];
        let match_in_line_start = range.start - line_start;
        let match_in_line_end = range.end.min(line_end) - line_start;
        let (snippet, snippet_match_range) =
            build_snippet(line, match_in_line_start..match_in_line_end);

        out.push(WorkspaceSearchMatch {
            line_number: current_line,
            byte_offset: range.start,
            byte_end: range.end,
            snippet,
            snippet_match_range,
        });
    }
    out
}

fn build_snippet(line: &str, match_range: Range<usize>) -> (String, Range<usize>) {
    let trimmed_start = line.len() - line.trim_start().len();
    let trimmed = line[trimmed_start..].trim_end();
    if trimmed.is_empty() {
        return (String::new(), 0..0);
    }

    let rel_start = match_range
        .start
        .saturating_sub(trimmed_start)
        .min(trimmed.len());
    let rel_end = match_range
        .end
        .saturating_sub(trimmed_start)
        .min(trimmed.len());

    let mut char_indices: Vec<usize> = trimmed.char_indices().map(|(i, _)| i).collect();
    let char_count = char_indices.len();
    char_indices.push(trimmed.len());

    let match_start_char = char_indices
        .binary_search(&rel_start)
        .unwrap_or_else(|i| i.saturating_sub(1));
    if char_count <= MAX_SNIPPET_CHARS && match_start_char <= SNIPPET_LEADING_CONTEXT_CHARS {
        let s = trimmed.floor_char_boundary(rel_start);
        let e = trimmed
            .ceil_char_boundary(rel_end)
            .max(s)
            .min(trimmed.len());
        return (trimmed.to_owned(), s..e);
    }

    // Window around the match so it is always visible in narrow sidebars and long lines.
    let win_start_char = match_start_char.saturating_sub(SNIPPET_LEADING_CONTEXT_CHARS);
    let win_end_char = (win_start_char + MAX_SNIPPET_CHARS).min(char_count);
    let win_start_byte = char_indices[win_start_char];
    let win_end_byte = char_indices[win_end_char];

    let mut snippet = String::with_capacity(win_end_byte - win_start_byte + 8);
    let prefix_len = if win_start_char > 0 {
        snippet.push('…');
        '…'.len_utf8()
    } else {
        0
    };
    snippet.push_str(&trimmed[win_start_byte..win_end_byte]);
    if win_end_char < char_count {
        snippet.push('…');
    }

    let hl_start = prefix_len + rel_start.saturating_sub(win_start_byte);
    let hl_end = prefix_len + rel_end.min(win_end_byte).saturating_sub(win_start_byte);
    let hl_start = snippet.floor_char_boundary(hl_start);
    let hl_end = snippet.ceil_char_boundary(hl_end).max(hl_start);

    (snippet, hl_start..hl_end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn run_sync_job(
        root: &Path,
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
        use_regex: bool,
        show_all_files: bool,
        dirty_buffers: HashMap<PathBuf, Arc<FingerprintSnapshot>>,
    ) -> WorkspaceSearchState {
        let mut state = WorkspaceSearchState::default();
        let generation = state.begin_scan(root.to_path_buf());
        let mut worker = WorkspaceSearchWorker::new();
        worker.enqueue(WorkspaceSearchJob {
            window_key: "main".to_owned(),
            root: root.to_path_buf(),
            query: query.to_owned(),
            case_sensitive,
            whole_word,
            use_regex,
            show_all_files,
            generation,
            cancel_token: Arc::clone(&state.cancel_token),
            dirty_buffers,
            indexed_tag_candidates: None,
            wake_handle: None,
        });
        worker.flush();
        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id())
        );
        assert!(worker.jobs_completed() >= 1);
        for update in worker.drain_completed() {
            state.apply_update(update);
        }
        state
    }

    #[test]
    fn walks_nested_markdown_and_skips_hidden_and_non_markdown() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("note.md"), "# Hello\nfindme here\n").unwrap();
        std::fs::write(root.join("ignore.txt"), "findme in txt\n").unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("sub/deep/doc.mdx"), "another findme line\n").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/hidden.md"), "findme in git\n").unwrap();
        std::fs::write(root.join(".secret.md"), "findme in hidden file\n").unwrap();

        let state = run_sync_job(root, "findme", false, false, false, false, HashMap::new());
        assert!(!state.scanning);
        assert_eq!(state.total_files_matched, 2);
        assert_eq!(state.total_matches, 2);
        let paths: Vec<&str> = state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(paths, vec!["note.md", "sub/deep/doc.mdx"]);
        assert_eq!(state.groups[0].matches[0].line_number, 2);
        assert_eq!(state.groups[0].matches[0].snippet, "findme here");
        let r = state.groups[0].matches[0].snippet_match_range.clone();
        assert_eq!(&state.groups[0].matches[0].snippet[r], "findme");

        // With show_all_files = true, hidden markdown files are included too.
        let state_all = run_sync_job(root, "findme", false, false, false, true, HashMap::new());
        assert_eq!(state_all.total_files_matched, 4);
        assert_eq!(state_all.total_matches, 4);
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlink_cycles_without_infinite_recursion() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/doc.md"), "cycle_needle\n").unwrap();
        symlink(root, root.join("a/b/loop_to_root")).unwrap();
        symlink(root.join("a"), root.join("a/b/loop_to_a")).unwrap();

        let state = run_sync_job(
            root,
            "cycle_needle",
            false,
            false,
            false,
            false,
            HashMap::new(),
        );
        assert!(!state.scanning);
        assert_eq!(state.total_files_matched, 1);
        assert_eq!(state.total_matches, 1);
        assert_eq!(state.groups[0].display_path, "a/b/doc.md");
    }

    #[test]
    fn dirty_buffer_overlay_overrides_stale_disk_content() {
        use crate::doc_store::LineEnding;
        use crate::document::OpenDocument;
        use crate::rich_md::EditorBlock;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source_file = root.join("draft_source.md");
        let blocks_file = root.join("draft_blocks.md");
        std::fs::write(&source_file, "old_disk_source_token\n").unwrap();
        std::fs::write(&blocks_file, "# Title\n\nold_disk_blocks_token\n").unwrap();

        let source_snapshot = Arc::new(FingerprintSnapshot::Source {
            text: Arc::from("fresh_unsaved_source_token\n"),
            line_ending: LineEnding::Lf,
        });

        let mut preview_doc = OpenDocument::file(
            "# Title\n\nold_disk_blocks_token\n".to_owned(),
            blocks_file.clone(),
        );
        if let Some(EditorBlock::Rich { edit, .. }) = preview_doc.blocks.materialize_mut(1) {
            edit.text = "fresh_unsaved_blocks_token".to_owned();
        }
        preview_doc.mark_blocks_modified();
        let blocks_snapshot = preview_doc.fingerprint_snapshot();
        assert!(matches!(
            blocks_snapshot.as_ref(),
            FingerprintSnapshot::Blocks { .. }
        ));

        let mut dirty = HashMap::new();
        dirty.insert(source_file, source_snapshot);
        dirty.insert(blocks_file, blocks_snapshot);

        let old_source_state = run_sync_job(
            root,
            "old_disk_source_token",
            false,
            false,
            false,
            false,
            dirty.clone(),
        );
        assert_eq!(old_source_state.total_matches, 0);

        let old_blocks_state = run_sync_job(
            root,
            "old_disk_blocks_token",
            false,
            false,
            false,
            false,
            dirty.clone(),
        );
        assert_eq!(old_blocks_state.total_matches, 0);

        let new_source_state = run_sync_job(
            root,
            "fresh_unsaved_source_token",
            false,
            false,
            false,
            false,
            dirty.clone(),
        );
        assert_eq!(new_source_state.total_files_matched, 1);
        assert_eq!(new_source_state.total_matches, 1);
        assert_eq!(
            new_source_state.groups[0].matches[0].snippet,
            "fresh_unsaved_source_token"
        );

        let new_blocks_state = run_sync_job(
            root,
            "fresh_unsaved_blocks_token",
            false,
            false,
            false,
            false,
            dirty,
        );
        assert_eq!(new_blocks_state.total_files_matched, 1);
        assert_eq!(new_blocks_state.total_matches, 1);
        assert_eq!(
            new_blocks_state.groups[0].matches[0].snippet,
            "fresh_unsaved_blocks_token"
        );
    }

    #[test]
    fn cancels_obsolete_generation_between_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..12 {
            std::fs::write(root.join(format!("f{i:02}.md")), "alpha beta\n").unwrap();
        }

        let mut state = WorkspaceSearchState::default();
        let mut worker = WorkspaceSearchWorker::new();
        worker.set_per_file_delay(Some(Duration::from_millis(8)));

        let gen1 = state.begin_scan(root.to_path_buf());
        worker.enqueue(WorkspaceSearchJob {
            window_key: "main".to_owned(),
            root: root.to_path_buf(),
            query: "alpha".to_owned(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            show_all_files: false,
            generation: gen1,
            cancel_token: Arc::clone(&state.cancel_token),
            dirty_buffers: HashMap::new(),
            indexed_tag_candidates: None,
            wake_handle: None,
        });

        // Immediately supersede with gen2 while gen1 is running.
        std::thread::sleep(Duration::from_millis(12));
        worker.set_per_file_delay(None);
        let gen2 = state.begin_scan(root.to_path_buf());
        worker.enqueue(WorkspaceSearchJob {
            window_key: "main".to_owned(),
            root: root.to_path_buf(),
            query: "beta".to_owned(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            show_all_files: false,
            generation: gen2,
            cancel_token: Arc::clone(&state.cancel_token),
            dirty_buffers: HashMap::new(),
            indexed_tag_candidates: None,
            wake_handle: None,
        });

        worker.flush();
        for update in worker.drain_completed() {
            state.apply_update(update);
        }

        assert!(!state.scanning);
        assert_eq!(state.active_gen, gen2);
        assert_eq!(state.total_files_matched, 12);
        assert_eq!(state.total_matches, 12);
        for group in &state.groups {
            let m = &group.matches[0];
            assert_eq!(&m.snippet[m.snippet_match_range.clone()], "beta");
        }
    }

    #[test]
    fn skips_binary_files_and_reports_invalid_regex_and_case_whole_word() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("binary.md"), b"needle\0binary").unwrap();
        std::fs::write(root.join("words.md"), "Foo foo foobar\n").unwrap();

        let err_state = run_sync_job(root, "[unclosed", false, false, true, false, HashMap::new());
        assert!(!err_state.scanning);
        assert!(err_state.regex_error.is_some());
        assert_eq!(err_state.total_matches, 0);

        let exact = run_sync_job(root, "foo", true, true, false, false, HashMap::new());
        assert_eq!(exact.total_files_matched, 1);
        assert_eq!(exact.total_matches, 1);
        assert_eq!(exact.groups[0].display_path, "words.md");
        assert_eq!(exact.groups[0].matches[0].byte_offset, 4);
    }

    #[test]
    fn snippet_windowing_preserves_utf8_boundaries_and_highlight_range() {
        let long_line = format!("{}中文目标{}", "a".repeat(120), "b".repeat(120));
        let start = 120;
        let end = start + "中文目标".len();
        let (snippet, hl) = build_snippet(&long_line, start..end);
        assert!(snippet.starts_with('…'));
        assert!(snippet.ends_with('…'));
        assert_eq!(&snippet[hl], "中文目标");
    }

    fn make_test_group(name: &str, match_count: usize) -> WorkspaceSearchFileGroup {
        let path = PathBuf::from(format!("/workspace/{name}"));
        let matches = (0..match_count)
            .map(|i| WorkspaceSearchMatch {
                line_number: i + 1,
                byte_offset: i * 16,
                byte_end: i * 16 + 6,
                snippet: format!("needle line {}", i + 1),
                snippet_match_range: 0..6,
            })
            .collect();
        WorkspaceSearchFileGroup {
            path,
            canonical_path: None,
            display_path: name.to_owned(),
            matches,
        }
    }

    fn assert_flat_rows_match_full_rebuild(state: &WorkspaceSearchState) {
        let mut rebuilt = state.clone();
        rebuilt.rebuild_flat_rows();
        assert_eq!(state.flat_rows, rebuilt.flat_rows);
    }

    #[test]
    fn streaming_batch_and_finished_append_rows_matching_full_rebuild() {
        let mut state = WorkspaceSearchState::default();
        let generation = state.begin_scan(PathBuf::from("/workspace"));
        let rev_after_begin = state.results_rev;

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![make_test_group("a.md", 2), make_test_group("b.md", 1)],
                files_scanned: 5,
            },
        }));
        assert_eq!(state.results_rev, rev_after_begin.wrapping_add(1));
        assert_eq!(state.total_files_matched, 2);
        assert_eq!(state.total_matches, 3);
        assert_eq!(state.files_scanned, 5);
        assert!(state.scanning);
        assert_flat_rows_match_full_rebuild(&state);

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![make_test_group("sub/c.md", 3)],
                files_scanned: 12,
            },
        }));
        assert_eq!(state.results_rev, rev_after_begin.wrapping_add(2));
        assert_eq!(state.total_files_matched, 3);
        assert_eq!(state.total_matches, 6);
        assert_eq!(state.files_scanned, 12);
        assert_flat_rows_match_full_rebuild(&state);

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Finished {
                groups: vec![make_test_group("sub/d.md", 2)],
                files_scanned: 20,
                truncated: true,
                regex_error: None,
            },
        }));
        assert_eq!(state.results_rev, rev_after_begin.wrapping_add(3));
        assert_eq!(state.total_files_matched, 4);
        assert_eq!(state.total_matches, 8);
        assert_eq!(state.files_scanned, 20);
        assert!(state.truncated);
        assert!(!state.scanning);
        assert_eq!(state.flat_rows.len(), 4 + 8);
        assert_flat_rows_match_full_rebuild(&state);
    }

    #[test]
    fn incremental_append_respects_pre_collapsed_files_across_begin_scan() {
        let mut state = WorkspaceSearchState::default();
        let collapsed_path = PathBuf::from("/workspace/collapsed.md");
        state.toggle_file_collapsed(&collapsed_path);
        assert!(state.is_file_collapsed(&collapsed_path));

        let generation = state.begin_scan(PathBuf::from("/workspace"));
        assert!(state.is_file_collapsed(&collapsed_path));

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![
                    make_test_group("collapsed.md", 4),
                    make_test_group("expanded.md", 2),
                ],
                files_scanned: 2,
            },
        }));
        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Finished {
                groups: vec![make_test_group("tail.md", 1)],
                files_scanned: 3,
                truncated: false,
                regex_error: None,
            },
        }));

        // collapsed.md contributes only its header; expanded.md contributes 1 + 2; tail.md contributes 1 + 1.
        assert_eq!(state.flat_rows.len(), 1 + 3 + 2);
        assert_flat_rows_match_full_rebuild(&state);
    }

    #[test]
    fn mid_scan_toggle_file_collapsed_stays_consistent_with_subsequent_batches() {
        let mut state = WorkspaceSearchState::default();
        let generation = state.begin_scan(PathBuf::from("/workspace"));

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![
                    make_test_group("first.md", 3),
                    make_test_group("second.md", 2)
                ],
                files_scanned: 2,
            },
        }));
        assert_eq!(state.flat_rows.len(), 7);
        assert_flat_rows_match_full_rebuild(&state);

        // Collapse first.md mid-scan.
        state.toggle_file_collapsed(Path::new("/workspace/first.md"));
        assert_eq!(state.flat_rows.len(), 4);
        assert_flat_rows_match_full_rebuild(&state);

        // Subsequent batch and finish append after the collapsed prefix.
        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![make_test_group("third.md", 2)],
                files_scanned: 3,
            },
        }));
        assert_eq!(state.flat_rows.len(), 7);
        assert_flat_rows_match_full_rebuild(&state);

        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Finished {
                groups: vec![make_test_group("fourth.md", 1)],
                files_scanned: 4,
                truncated: false,
                regex_error: None,
            },
        }));
        assert_eq!(state.flat_rows.len(), 9);
        assert_flat_rows_match_full_rebuild(&state);

        // Expanding first.md restores all match rows in exact order.
        state.toggle_file_collapsed(Path::new("/workspace/first.md"));
        assert_eq!(state.flat_rows.len(), 12);
        assert_flat_rows_match_full_rebuild(&state);
    }

    #[test]
    fn empty_updates_bump_results_rev_and_stale_generations_are_ignored() {
        let mut state = WorkspaceSearchState::default();
        let generation = state.begin_scan(PathBuf::from("/workspace"));
        let rev0 = state.results_rev;

        // Stale generation is ignored without bumping results_rev.
        assert!(!state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation: generation + 99,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: vec![make_test_group("stale.md", 1)],
                files_scanned: 100,
            },
        }));
        assert_eq!(state.results_rev, rev0);
        assert!(state.groups.is_empty());
        assert!(state.flat_rows.is_empty());

        // Empty Batch still bumps results_rev and updates files_scanned.
        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Batch {
                groups: Vec::new(),
                files_scanned: 10,
            },
        }));
        assert_eq!(state.results_rev, rev0.wrapping_add(1));
        assert_eq!(state.files_scanned, 10);
        assert!(state.scanning);

        // Empty Finished still bumps results_rev and clears scanning.
        assert!(state.apply_update(WorkspaceSearchUpdate {
            window_key: "main".to_owned(),
            generation,
            kind: WorkspaceSearchUpdateKind::Finished {
                groups: Vec::new(),
                files_scanned: 25,
                truncated: false,
                regex_error: None,
            },
        }));
        assert_eq!(state.results_rev, rev0.wrapping_add(2));
        assert_eq!(state.files_scanned, 25);
        assert!(!state.scanning);
        assert!(state.flat_rows.is_empty());
    }

    #[ignore]
    #[test]
    fn benchmark_incremental_streaming_62_batches_10000_matches() {
        // 62 batches of 16 files = 992 files totaling 10,000 matches (992 * 10 + 80 = 10,000).
        let mut batches: Vec<Vec<WorkspaceSearchFileGroup>> = Vec::with_capacity(62);
        let mut remaining_matches = MAX_TOTAL_MATCHES;
        let total_files = 62 * RESULT_BATCH_FILES;
        for batch_idx in 0..62 {
            let mut batch = Vec::with_capacity(RESULT_BATCH_FILES);
            for file_in_batch in 0..RESULT_BATCH_FILES {
                let global_idx = batch_idx * RESULT_BATCH_FILES + file_in_batch;
                let files_left = total_files - global_idx;
                let count = remaining_matches / files_left;
                remaining_matches -= count;
                batch.push(make_test_group(
                    &format!("dir/file_{global_idx:04}.md"),
                    count,
                ));
            }
            batches.push(batch);
        }
        assert_eq!(remaining_matches, 0);

        // Measure simulated baseline (calling rebuild_flat_rows on every batch + finish).
        let mut baseline = WorkspaceSearchState::default();
        let _ = baseline.begin_scan(PathBuf::from("/workspace"));
        let t_base = Instant::now();
        for batch in batches.clone() {
            for group in batch {
                baseline.total_matches += group.matches.len();
                baseline.total_files_matched += 1;
                baseline.groups.push(group);
            }
            baseline.rebuild_flat_rows();
        }
        baseline.scanning = false;
        baseline.rebuild_flat_rows();
        let baseline_elapsed = t_base.elapsed();

        // Measure post-fix incremental apply_update across 61 Batch updates + 1 Finished update.
        let mut incremental = WorkspaceSearchState::default();
        let generation = incremental.begin_scan(PathBuf::from("/workspace"));
        let last_idx = batches.len() - 1;
        let t_inc = Instant::now();
        for (i, batch) in batches.into_iter().enumerate() {
            let kind = if i == last_idx {
                WorkspaceSearchUpdateKind::Finished {
                    groups: batch,
                    files_scanned: (i + 1) * RESULT_BATCH_FILES,
                    truncated: true,
                    regex_error: None,
                }
            } else {
                WorkspaceSearchUpdateKind::Batch {
                    groups: batch,
                    files_scanned: (i + 1) * RESULT_BATCH_FILES,
                }
            };
            assert!(incremental.apply_update(WorkspaceSearchUpdate {
                window_key: "main".to_owned(),
                generation,
                kind,
            }));
        }
        let incremental_elapsed = t_inc.elapsed();

        assert_eq!(incremental.total_matches, MAX_TOTAL_MATCHES);
        assert_eq!(incremental.flat_rows, baseline.flat_rows);
        eprintln!(
            "workspace_search 62 batches / 10,000 matches: baseline={:?}, incremental={:?}, speedup={:.2}x",
            baseline_elapsed,
            incremental_elapsed,
            baseline_elapsed.as_secs_f64() / incremental_elapsed.as_secs_f64().max(1e-9),
        );
    }

    #[test]
    fn parse_workspace_search_query_handles_tag_operators_and_plain_queries() {
        let plain = parse_workspace_search_query("hello: world");
        assert!(plain.tag_filters.is_empty());
        assert!(!plain.has_invalid_tag);
        assert_eq!(plain.text_query, "hello: world");

        let tag_only = parse_workspace_search_query("tag:#Project/Alpha");
        assert_eq!(tag_only.tag_filters, vec!["project/alpha"]);
        assert!(!tag_only.has_invalid_tag);
        assert!(tag_only.text_query.is_empty());

        let combined = parse_workspace_search_query("tag:inbox TAG:#review (foo|bar)");
        assert_eq!(combined.tag_filters, vec!["inbox", "review"]);
        assert!(!combined.has_invalid_tag);
        assert_eq!(combined.text_query, "(foo|bar)");

        let invalid = parse_workspace_search_query("tag:#123 deadline");
        assert!(invalid.has_invalid_tag);
    }

    #[test]
    fn tag_search_supports_exact_nested_combined_regex_and_tag_only_queries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let alpha = root.join("alpha.md");
        let alpha_child = root.join("alpha_child.md");
        let alphabet = root.join("alphabet.md");
        let untagged = root.join("untagged.md");

        std::fs::write(
            &alpha,
            "---\ntags: [project/alpha, review]\n---\nDeadline is Friday.\n",
        )
        .unwrap();
        std::fs::write(
            &alpha_child,
            "Notes for #project/alpha/v2 with milestone and deadline.\n",
        )
        .unwrap();
        std::fs::write(&alphabet, "Tagged #project/alphabet deadline.\n").unwrap();
        std::fs::write(&untagged, "Plain note with deadline.\n").unwrap();

        // Tag-only search with `#` matches exact + nested child, excludes prefix collision & untagged.
        let tag_only = run_sync_job(
            root,
            "tag:#project/alpha",
            false,
            false,
            false,
            false,
            HashMap::new(),
        );
        let paths: Vec<&str> = tag_only
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(paths, vec!["alpha.md", "alpha_child.md"]);
        assert_eq!(tag_only.groups[0].matches[0].line_number, 2);
        assert_eq!(tag_only.groups[1].matches[0].line_number, 1);

        // Tag-only search without `#` behaves identically.
        let tag_no_hash = run_sync_job(
            root,
            "tag:project/alpha",
            false,
            false,
            false,
            false,
            HashMap::new(),
        );
        assert_eq!(tag_no_hash.total_files_matched, 2);

        // Combined tag + text query restricts results to tagged files and highlights text match.
        let combined = run_sync_job(
            root,
            "tag:#project/alpha deadline",
            false,
            false,
            false,
            false,
            HashMap::new(),
        );
        let combined_paths: Vec<&str> = combined
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(combined_paths, vec!["alpha.md", "alpha_child.md"]);
        assert_eq!(combined.groups[0].matches[0].line_number, 4);
        let hl = combined.groups[0].matches[0].snippet_match_range.clone();
        assert_eq!(
            combined.groups[0].matches[0].snippet[hl].to_lowercase(),
            "deadline"
        );

        // Multiple tag: filters use AND semantics.
        let multi = run_sync_job(
            root,
            "tag:#project/alpha tag:#review",
            false,
            false,
            false,
            false,
            HashMap::new(),
        );
        assert_eq!(multi.total_files_matched, 1);
        assert_eq!(multi.groups[0].display_path, "alpha.md");

        // Combining tag: with use_regex = true does not treat tag: as regex syntax.
        let regex_res = run_sync_job(
            root,
            "tag:#project/alpha (milestone|Friday)",
            false,
            false,
            true,
            false,
            HashMap::new(),
        );
        assert!(regex_res.regex_error.is_none());
        assert_eq!(regex_res.total_files_matched, 2);

        // Dirty buffer adding a tag makes an untagged file match immediately.
        let mut dirty = HashMap::new();
        dirty.insert(
            untagged.clone(),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("Now tagged #project/alpha deadline.\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );
        let dirty_res = run_sync_job(
            root,
            "tag:#project/alpha deadline",
            false,
            false,
            false,
            false,
            dirty,
        );
        assert_eq!(dirty_res.total_files_matched, 3);
    }

    fn run_sync_job_with_metrics(
        root: &Path,
        query: &str,
        show_all_files: bool,
        dirty_buffers: HashMap<PathBuf, Arc<FingerprintSnapshot>>,
        indexed_tag_candidates: Option<Vec<IndexedTagCandidate>>,
    ) -> (WorkspaceSearchState, usize, usize) {
        let mut state = WorkspaceSearchState::default();
        let generation = state.begin_scan(root.to_path_buf());
        let mut worker = WorkspaceSearchWorker::new();
        worker.enqueue(WorkspaceSearchJob {
            window_key: "main".to_owned(),
            root: root.to_path_buf(),
            query: query.to_owned(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            show_all_files,
            generation,
            cancel_token: Arc::clone(&state.cancel_token),
            dirty_buffers,
            indexed_tag_candidates,
            wake_handle: None,
        });
        worker.flush();
        for update in worker.drain_completed() {
            state.apply_update(update);
        }
        (
            state,
            worker.last_canonicalize_calls(),
            worker.last_walked_directories(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn walk_directory_skips_symlink_cycles_without_canonicalizing_regular_dirs_or_files() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::create_dir_all(root.join("d/e")).unwrap();
        std::fs::write(root.join("root.md"), "needle in root\n").unwrap();
        std::fs::write(root.join("a/b/c/deep.md"), "needle in deep\n").unwrap();
        std::fs::write(root.join("d/e/other.md"), "needle in other\n").unwrap();

        // Symlink cycles pointing back to both root and a nested regular directory.
        symlink(root, root.join("a/b/c/loop_to_root")).unwrap();
        symlink(root.join("a/b"), root.join("a/b/c/loop_to_nested")).unwrap();
        // Symlink to a regular markdown file.
        symlink(root.join("d/e/other.md"), root.join("a/linked_other.md")).unwrap();

        // Include a dirty buffer so any regression to per-file canonicalization is caught.
        let mut dirty = HashMap::new();
        dirty.insert(
            root.join("root.md"),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("needle in dirty root\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );

        let (state, canon_calls, walked_dirs) =
            run_sync_job_with_metrics(root, "needle", false, dirty, None);
        assert!(!state.scanning);
        assert_eq!(state.total_files_matched, 3);
        assert_eq!(state.total_matches, 3);
        // 1 canonicalize for root + 2 symlink dir cycles + 1 symlink file = 4.
        // Zero canonicalize calls for the 5 regular subdirectories or 3 regular markdown files.
        assert_eq!(canon_calls, 4);
        assert_eq!(walked_dirs, 6); // root + a + a/b + a/b/c + d + d/e

        // Regular files still get their derived canonical_path populated, and symlink aliases
        // collapse onto the real workspace path.
        let root_canon = std::fs::canonicalize(root).unwrap();
        let root_group = state
            .groups
            .iter()
            .find(|g| g.display_path == "root.md")
            .unwrap();
        assert_eq!(
            root_group.canonical_path.as_deref(),
            Some(root_canon.join("root.md").as_path())
        );
        let other_group = state
            .groups
            .iter()
            .find(|g| g.display_path == "d/e/other.md")
            .unwrap();
        assert_eq!(
            other_group.canonical_path.as_deref(),
            Some(root_canon.join("d/e/other.md").as_path())
        );
        assert!(
            state
                .groups
                .iter()
                .all(|g| g.display_path != "a/linked_other.md")
        );
    }

    #[cfg(unix)]
    #[test]
    fn dirty_tabs_with_symlinked_files_and_symlinked_root_match_accurately() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let real_root = tmp.path().join("real_ws");
        let link_root = tmp.path().join("link_ws");
        std::fs::create_dir_all(real_root.join("sub")).unwrap();
        symlink(&real_root, &link_root).unwrap();

        let real_note = real_root.join("sub/real.md");
        let link_note = real_root.join("sub/alias.md");
        std::fs::write(&real_note, "stale disk content\n").unwrap();
        symlink(&real_note, &link_note).unwrap();

        let canon_note = std::fs::canonicalize(&real_note).unwrap();
        let snap = Arc::new(FingerprintSnapshot::Source {
            text: Arc::from("unsaved_symlink_root_needle\n"),
            line_ending: crate::doc_store::LineEnding::Lf,
        });
        // Mirror `snapshot_dirty_buffers`: store under both raw symlink path and canonical path.
        let mut dirty = HashMap::new();
        dirty.insert(link_root.join("sub/alias.md"), Arc::clone(&snap));
        dirty.insert(canon_note.clone(), snap);

        let (state, canon_calls, _walked_dirs) = run_sync_job_with_metrics(
            &link_root,
            "unsaved_symlink_root_needle",
            false,
            dirty,
            None,
        );
        assert!(!state.scanning);
        // The symlink alias and the real file resolve to one canonical file, reported once
        // under the real workspace-relative path.
        let display_paths: Vec<&str> = state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(display_paths, vec!["sub/real.md"]);
        assert_eq!(state.total_files_matched, 1);
        assert_eq!(state.total_matches, 1);
        for g in &state.groups {
            assert_eq!(g.canonical_path.as_deref(), Some(canon_note.as_path()));
        }
        // 1 for root + 1 for symlink file `sub/alias.md` = 2 (0 for `sub` dir or `sub/real.md`).
        assert_eq!(canon_calls, 2);
    }

    #[test]
    fn indexed_tag_scan_bypasses_walk_handles_dirty_add_remove_order_and_dedup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("Beta")).unwrap();
        std::fs::create_dir_all(root.join("alpha/nested")).unwrap();
        std::fs::create_dir_all(root.join("unrelated_dir")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();

        let root_z = root.join("z.md");
        let alpha_file = root.join("alpha/file.md");
        let alpha_nested = root.join("alpha/nested/deep.md");
        let beta_file = root.join("Beta/note.md");
        let removed_tag_file = root.join("removed.md");
        let added_tag_file = root.join("added.md");
        let hidden_file = root.join(".hidden/secret.md");

        std::fs::write(&root_z, "Root note #work\n").unwrap();
        std::fs::write(&alpha_file, "Alpha note #work\n").unwrap();
        std::fs::write(&alpha_nested, "Deep note #work\n").unwrap();
        std::fs::write(&beta_file, "Beta note #work\n").unwrap();
        std::fs::write(&removed_tag_file, "Had tag on disk #work\n").unwrap();
        std::fs::write(&added_tag_file, "Untagged on disk\n").unwrap();
        std::fs::write(&hidden_file, "Hidden #work\n").unwrap();
        for i in 0..25 {
            std::fs::write(
                root.join(format!("unrelated_dir/u{i:02}.md")),
                "Unrelated note\n",
            )
            .unwrap();
        }

        let make_cand = |p: &Path| IndexedTagCandidate {
            path: p.to_path_buf(),
            canonical_path: std::fs::canonicalize(p).unwrap(),
        };
        // Intentionally unsorted and containing a duplicate entry to verify sorting & deduplication.
        let indexed_candidates = vec![
            make_cand(&beta_file),
            make_cand(&alpha_nested),
            make_cand(&removed_tag_file),
            make_cand(&root_z),
            make_cand(&alpha_file),
            make_cand(&root_z),
        ];

        let mut dirty = HashMap::new();
        // Dirty buffer adds `#work` to `added.md` (not in indexed_candidates).
        let added_snap = Arc::new(FingerprintSnapshot::Source {
            text: Arc::from("Now has #work in memory\n"),
            line_ending: crate::doc_store::LineEnding::Lf,
        });
        dirty.insert(added_tag_file.clone(), Arc::clone(&added_snap));
        dirty.insert(std::fs::canonicalize(&added_tag_file).unwrap(), added_snap);

        // Dirty buffer removes `#work` from `removed.md` (present in indexed_candidates).
        let removed_snap = Arc::new(FingerprintSnapshot::Source {
            text: Arc::from("Tag removed in memory\n"),
            line_ending: crate::doc_store::LineEnding::Lf,
        });
        dirty.insert(removed_tag_file.clone(), Arc::clone(&removed_snap));
        dirty.insert(
            std::fs::canonicalize(&removed_tag_file).unwrap(),
            removed_snap,
        );

        // Dirty hidden file with `#work` should still be excluded when `show_all_files = false`.
        dirty.insert(
            hidden_file.clone(),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("Dirty hidden #work\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );

        let (direct_state, canon_calls, walked_dirs) = run_sync_job_with_metrics(
            root,
            "tag:#work",
            false,
            dirty.clone(),
            Some(indexed_candidates),
        );
        let (walk_state, _, full_walked_dirs) =
            run_sync_job_with_metrics(root, "tag:#work", false, dirty, None);

        assert_eq!(
            walked_dirs, 0,
            "indexed tag query must bypass walk_directory"
        );
        assert!(full_walked_dirs >= 4);
        assert_eq!(
            canon_calls, 1,
            "only root should be canonicalized for regular indexed candidates and dirty buffers"
        );

        let direct_paths: Vec<&str> = direct_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        let walk_paths: Vec<&str> = walk_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        // Root files before subdirectories, sorted case-insensitively by path segments.
        assert_eq!(
            direct_paths,
            vec![
                "added.md",
                "z.md",
                "alpha/file.md",
                "alpha/nested/deep.md",
                "Beta/note.md",
            ]
        );
        assert_eq!(direct_paths, walk_paths);
        assert_eq!(direct_state.total_files_matched, 5);
        assert_eq!(direct_state.total_matches, walk_state.total_matches);
    }

    #[cfg(unix)]
    #[test]
    fn indexed_tag_scan_deduplicates_symlinked_dirty_buffer_aliasing_indexed_note() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let real = root.join("real.md");
        let link = root.join("link.md");
        std::fs::write(&real, "Disk #work\n").unwrap();
        symlink(&real, &link).unwrap();

        let real_canon = std::fs::canonicalize(&real).unwrap();
        let indexed_candidates = vec![IndexedTagCandidate {
            path: real.clone(),
            canonical_path: real_canon.clone(),
        }];

        let snap = Arc::new(FingerprintSnapshot::Source {
            text: Arc::from("Dirty #work updated\n"),
            line_ending: crate::doc_store::LineEnding::Lf,
        });
        let mut dirty = HashMap::new();
        dirty.insert(link.clone(), Arc::clone(&snap));
        dirty.insert(real_canon.clone(), snap);

        let (state, _canon_calls, walked_dirs) =
            run_sync_job_with_metrics(root, "tag:#work", false, dirty, Some(indexed_candidates));
        assert_eq!(walked_dirs, 0);
        assert_eq!(state.total_files_matched, 1);
        assert_eq!(state.groups[0].display_path, "real.md");
        assert_eq!(state.groups[0].matches[0].snippet, "Dirty #work updated");
    }

    #[test]
    fn regression_non_symlink_canon_and_direct_tag_scan_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut matched_candidates = Vec::new();
        for dir_idx in 0..10 {
            let dir = root.join(format!("folder_{dir_idx:02}"));
            std::fs::create_dir_all(&dir).unwrap();
            for file_idx in 0..20 {
                let path = dir.join(format!("note_{file_idx:02}.md"));
                if dir_idx == 0 && file_idx < 3 {
                    std::fs::write(&path, "# Tagged\nBody #target needle\n").unwrap();
                    matched_candidates.push(IndexedTagCandidate {
                        canonical_path: std::fs::canonicalize(&path).unwrap(),
                        path,
                    });
                } else {
                    std::fs::write(&path, "# Plain\nBody needle\n").unwrap();
                }
            }
        }

        let mut dirty = HashMap::new();
        dirty.insert(
            root.join("folder_09/note_19.md"),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("# Dirty\nBody needle\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );

        // Full walk with dirty tabs must not canonicalize any regular dirs or files.
        let (walk_state, walk_canon_calls, walk_dirs) =
            run_sync_job_with_metrics(root, "needle", false, dirty.clone(), None);
        assert_eq!(walk_state.total_files_matched, 200);
        assert_eq!(walk_dirs, 11);
        assert_eq!(
            walk_canon_calls, 1,
            "expected only 1 canonicalize call (root) for 200 regular files and 10 regular dirs"
        );

        // Indexed tag query must bypass walk_directory completely.
        let (tag_state, tag_canon_calls, tag_dirs) =
            run_sync_job_with_metrics(root, "tag:#target", false, dirty, Some(matched_candidates));
        assert_eq!(tag_state.total_files_matched, 3);
        assert_eq!(tag_dirs, 0);
        assert_eq!(tag_canon_calls, 1);
    }

    #[cfg(unix)]
    #[test]
    fn full_and_tag_search_share_real_path_canonical_dedup() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("z.md"), "#work needle in z\n").unwrap();
        symlink(root.join("z.md"), root.join("a-link.md")).unwrap();
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/note.md"), "#work needle in dir\n").unwrap();
        symlink(root.join("dir"), root.join("alias")).unwrap();

        let real_canon = std::fs::canonicalize(root.join("z.md")).unwrap();
        let note_canon = std::fs::canonicalize(root.join("dir/note.md")).unwrap();
        let indexed_candidates = vec![
            IndexedTagCandidate {
                path: root.join("a-link.md"),
                canonical_path: real_canon.clone(),
            },
            IndexedTagCandidate {
                path: root.join("z.md"),
                canonical_path: real_canon,
            },
            IndexedTagCandidate {
                path: root.join("alias/note.md"),
                canonical_path: note_canon,
            },
        ];

        let (full_state, full_canon_calls, _) =
            run_sync_job_with_metrics(root, "needle", false, HashMap::new(), None);
        let (tag_state, tag_canon_calls, tag_dirs) = run_sync_job_with_metrics(
            root,
            "tag:#work",
            false,
            HashMap::new(),
            Some(indexed_candidates),
        );

        let full_paths: Vec<&str> = full_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        let tag_paths: Vec<&str> = tag_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(full_paths, vec!["z.md", "dir/note.md"]);
        assert_eq!(tag_paths, full_paths);
        assert_eq!(full_state.total_files_matched, 2);
        assert_eq!(tag_state.total_files_matched, 2);
        assert_eq!(tag_state.total_matches, full_state.total_matches);
        assert_eq!(full_canon_calls, 3);
        assert_eq!(tag_canon_calls, 1);
        assert_eq!(tag_dirs, 0);
        assert!(
            full_state
                .groups
                .iter()
                .all(|g| g.display_path != "a-link.md" && g.display_path != "alias/note.md")
        );
        assert!(
            tag_state
                .groups
                .iter()
                .all(|g| g.display_path != "a-link.md" && g.display_path != "alias/note.md")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_symlink_aliases_collapse_to_real_workspace_paths() {
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("z.md"), "#work needle in z\n").unwrap();
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/note.md"), "#work needle in dir\n").unwrap();
        if symlink_file(root.join("z.md"), root.join("a-link.md")).is_err() {
            return;
        }
        if symlink_dir(root.join("dir"), root.join("alias")).is_err() {
            return;
        }

        let real_canon = std::fs::canonicalize(root.join("z.md")).unwrap();
        let note_canon = std::fs::canonicalize(root.join("dir/note.md")).unwrap();
        let indexed_candidates = vec![
            IndexedTagCandidate {
                path: root.join("a-link.md"),
                canonical_path: real_canon.clone(),
            },
            IndexedTagCandidate {
                path: root.join("z.md"),
                canonical_path: real_canon,
            },
            IndexedTagCandidate {
                path: root.join("alias/note.md"),
                canonical_path: note_canon,
            },
        ];

        let (full_state, full_canon_calls, _) =
            run_sync_job_with_metrics(root, "needle", false, HashMap::new(), None);
        let (tag_state, tag_canon_calls, tag_dirs) = run_sync_job_with_metrics(
            root,
            "tag:#work",
            false,
            HashMap::new(),
            Some(indexed_candidates),
        );

        let full_paths: Vec<&str> = full_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        let tag_paths: Vec<&str> = tag_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(full_paths, vec!["z.md", "dir/note.md"]);
        assert_eq!(tag_paths, full_paths);
        assert_eq!(full_state.total_files_matched, 2);
        assert_eq!(tag_state.total_files_matched, 2);
        assert_eq!(full_canon_calls, 3);
        assert_eq!(tag_canon_calls, 1);
        assert_eq!(tag_dirs, 0);
    }

    #[test]
    fn tag_direct_scan_skips_dirty_buffers_for_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let real = root.join("real.md");
        std::fs::write(&real, "#work disk\n").unwrap();
        std::fs::write(root.join("existing.md"), "plain disk\n").unwrap();

        let snap = |text: &str| {
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from(text),
                line_ending: crate::doc_store::LineEnding::Lf,
            })
        };
        let mut dirty = HashMap::new();
        dirty.insert(root.join("ghost.md"), snap("Ghost #work in memory\n"));
        dirty.insert(root.join("existing.md"), snap("Now #work in memory\n"));

        let indexed_candidates = vec![IndexedTagCandidate {
            path: real.clone(),
            canonical_path: std::fs::canonicalize(&real).unwrap(),
        }];
        let (direct_state, _, _) = run_sync_job_with_metrics(
            root,
            "tag:#work",
            false,
            dirty.clone(),
            Some(indexed_candidates),
        );
        let direct_paths: Vec<&str> = direct_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(direct_paths, vec!["existing.md", "real.md"]);
        assert_eq!(direct_state.total_files_matched, 2);
        assert!(
            direct_state
                .groups
                .iter()
                .all(|g| g.display_path != "ghost.md")
        );

        let walk_state = run_sync_job(root, "tag:#work", false, false, false, false, dirty);
        let walk_paths: Vec<&str> = walk_state
            .groups
            .iter()
            .map(|g| g.display_path.as_str())
            .collect();
        assert_eq!(walk_paths, direct_paths);
    }

    #[ignore]
    #[test]
    fn benchmark_workspace_search_symlink_only_canon_and_direct_tag_scan_5000_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut tag_candidates = Vec::new();
        for dir_idx in 0..100 {
            let dir = root.join(format!("group_{dir_idx:03}/sub"));
            std::fs::create_dir_all(&dir).unwrap();
            for file_idx in 0..50 {
                let path = dir.join(format!("doc_{file_idx:02}.md"));
                if dir_idx == 42 && file_idx < 10 {
                    std::fs::write(
                        &path,
                        "# Note\nContent with #benchtag and selective_needle.\n",
                    )
                    .unwrap();
                    tag_candidates.push(IndexedTagCandidate {
                        canonical_path: std::fs::canonicalize(&path).unwrap(),
                        path,
                    });
                } else {
                    std::fs::write(&path, "# Note\nRegular workspace content without match.\n")
                        .unwrap();
                }
            }
        }

        let mut dirty = HashMap::new();
        dirty.insert(
            root.join("group_000/sub/doc_00.md"),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("# Dirty Note\nRegular workspace content without match.\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );

        // Simulated baseline: full walk calling std::fs::canonicalize on every directory and file.
        fn baseline_canonicalizing_walk(
            dir: &Path,
            prepared: &PreparedQuery,
            tag_set: Option<&HashSet<PathBuf>>,
        ) -> (usize, usize) {
            let mut files = 0usize;
            let mut canons = 0usize;
            let Ok(rd) = std::fs::read_dir(dir) else {
                return (0, 0);
            };
            for item in rd.flatten() {
                let Ok(ft) = item.file_type() else {
                    continue;
                };
                let p = item.path();
                if ft.is_dir() {
                    let _ = std::fs::canonicalize(&p);
                    canons += 1;
                    let (f, c) = baseline_canonicalizing_walk(&p, prepared, tag_set);
                    files += f;
                    canons += c;
                } else if is_markdown_file(&p) {
                    let canon = std::fs::canonicalize(&p).ok();
                    canons += 1;
                    if let Some(set) = tag_set
                        && !set.contains(&p)
                        && !canon.as_ref().is_some_and(|c| set.contains(c))
                    {
                        continue;
                    }
                    if let Ok(text) = std::fs::read_to_string(&p)
                        && !prepared.find_matches(&text).is_empty()
                    {
                        files += 1;
                    }
                }
            }
            (files, canons)
        }

        let prepared = PreparedQuery::new("selective_needle", false, false, false);

        // 1. Full-text search with dirty tab: baseline vs post-fix.
        let t_base_full = Instant::now();
        let (base_full_files, base_full_canons) =
            baseline_canonicalizing_walk(root, &prepared, None);
        let base_full_elapsed = t_base_full.elapsed();

        let t_post_full = Instant::now();
        let (post_full_state, post_full_canons, _post_full_dirs) =
            run_sync_job_with_metrics(root, "selective_needle", false, dirty.clone(), None);
        let post_full_elapsed = t_post_full.elapsed();

        assert_eq!(base_full_files, 10);
        assert_eq!(post_full_state.total_files_matched, 10);
        assert!(base_full_canons > 5000);
        assert_eq!(post_full_canons, 1);

        // 2. Indexed `tag:` query: baseline walk+canonicalize vs direct indexed tag scan.
        let mut tag_set = HashSet::new();
        for c in &tag_candidates {
            tag_set.insert(c.path.clone());
            tag_set.insert(c.canonical_path.clone());
        }
        let t_base_tag = Instant::now();
        let (base_tag_files, base_tag_canons) =
            baseline_canonicalizing_walk(root, &prepared, Some(&tag_set));
        let base_tag_elapsed = t_base_tag.elapsed();

        let t_post_tag = Instant::now();
        let (post_tag_state, post_tag_canons, post_tag_dirs) = run_sync_job_with_metrics(
            root,
            "tag:#benchtag selective_needle",
            false,
            dirty,
            Some(tag_candidates),
        );
        let post_tag_elapsed = t_post_tag.elapsed();

        assert_eq!(base_tag_files, 10);
        assert_eq!(post_tag_state.total_files_matched, 10);
        assert!(base_tag_canons > 5000);
        assert_eq!(post_tag_canons, 1);
        assert_eq!(post_tag_dirs, 0);
        assert!(
            post_tag_elapsed < base_tag_elapsed,
            "direct indexed tag scan ({post_tag_elapsed:?}) should be faster than full walk ({base_tag_elapsed:?})"
        );

        eprintln!(
            "5,000-file full search (dirty tab): baseline={:?} ({} canon calls), post={:?} ({} canon calls), speedup={:.2}x",
            base_full_elapsed,
            base_full_canons,
            post_full_elapsed,
            post_full_canons,
            base_full_elapsed.as_secs_f64() / post_full_elapsed.as_secs_f64().max(1e-9),
        );
        eprintln!(
            "5,000-file indexed tag search: baseline={:?} ({} canon calls), post={:?} ({} canon calls, {} dirs walked), speedup={:.2}x",
            base_tag_elapsed,
            base_tag_canons,
            post_tag_elapsed,
            post_tag_canons,
            post_tag_dirs,
            base_tag_elapsed.as_secs_f64() / post_tag_elapsed.as_secs_f64().max(1e-9),
        );
    }

    #[test]
    fn regular_walk_avoids_per_file_canonicalize() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("folder/sub")).unwrap();
        std::fs::write(root.join("folder/sub/note.md"), "needle on disk\n").unwrap();
        let mut dirty = HashMap::new();
        dirty.insert(
            root.join("folder/sub/note.md"),
            Arc::new(FingerprintSnapshot::Source {
                text: Arc::from("needle in dirty buffer\n"),
                line_ending: crate::doc_store::LineEnding::Lf,
            }),
        );

        let (state, canon_calls, walked_dirs) =
            run_sync_job_with_metrics(root, "needle", false, dirty, None);
        assert_eq!(state.total_files_matched, 1);
        assert_eq!(state.total_matches, 1);
        assert_eq!(state.groups[0].matches[0].snippet, "needle in dirty buffer");
        assert_eq!(walked_dirs, 3); // root + folder + folder/sub
        assert_eq!(
            canon_calls, 1,
            "regular files and directories must not be canonicalized"
        );
    }
}
