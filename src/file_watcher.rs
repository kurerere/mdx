use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};

use crate::app::State;

/// Debounce window for coalescing bursts of OS filesystem events per path.
pub(crate) const WATCH_DEBOUNCE: Duration = Duration::from_millis(125);

/// Enriched filesystem watcher event produced on the `mdx-file-watcher` worker thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WatcherEvent {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) exists: bool,
    pub(crate) is_dir: bool,
    pub(crate) needs_rescan: bool,
}

/// Probes a debounced filesystem path on the watcher worker thread to populate
/// its canonical path, existence, and directory kind without blocking the UI thread.
pub(crate) fn probe_watcher_event(path: PathBuf) -> WatcherEvent {
    match std::fs::symlink_metadata(&path) {
        Ok(sym_meta) => {
            let is_dir = if sym_meta.file_type().is_symlink() {
                std::fs::metadata(&path).is_ok_and(|m| m.is_dir())
            } else {
                sym_meta.is_dir()
            };
            let canonical_path = std::fs::canonicalize(&path).ok();
            WatcherEvent {
                path,
                canonical_path,
                exists: true,
                is_dir,
                needs_rescan: false,
            }
        }
        Err(_) => WatcherEvent {
            path,
            canonical_path: None,
            exists: false,
            is_dir: false,
            needs_rescan: false,
        },
    }
}

#[derive(Default)]
struct CompletedEventQueue {
    queue: VecDeque<WatcherEvent>,
    index: HashMap<PathBuf, usize>,
}

impl CompletedEventQueue {
    fn push(&mut self, mut event: WatcherEvent) {
        if let Some(&idx) = self.index.get(&event.path) {
            event.needs_rescan |= self.queue[idx].needs_rescan;
            self.queue[idx] = event;
        } else {
            let idx = self.queue.len();
            self.index.insert(event.path.clone(), idx);
            self.queue.push_back(event);
        }
    }

    fn drain(&mut self) -> Vec<WatcherEvent> {
        self.index.clear();
        self.queue.drain(..).collect()
    }

    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.queue.len()
    }
}

struct FileWatcherInner {
    desired_dirs: BTreeSet<PathBuf>,
    uncached_files: BTreeSet<PathBuf>,
    desired_dirty: bool,
    wake_handle: Option<rune::AppHandle<State>>,
    pending_events: BTreeMap<PathBuf, (Instant, bool)>,
    in_flight_enrichment: bool,
    completed: CompletedEventQueue,
    shutdown: bool,
    #[cfg(test)]
    watch_sync_gen: u64,
    #[cfg(test)]
    applied_sync_gen: u64,
    #[cfg(test)]
    watched_dirs: BTreeSet<PathBuf>,
    #[cfg(test)]
    worker_exited: bool,
}

pub(crate) struct FileWatcher {
    shared: Arc<(Mutex<FileWatcherInner>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
    last_desired: BTreeSet<PathBuf>,
    last_uncached_files: BTreeSet<PathBuf>,
    last_has_wake: bool,
}

impl Default for FileWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl FileWatcher {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(FileWatcherInner {
                    desired_dirs: BTreeSet::new(),
                    uncached_files: BTreeSet::new(),
                    desired_dirty: false,
                    wake_handle: None,
                    pending_events: BTreeMap::new(),
                    in_flight_enrichment: false,
                    completed: CompletedEventQueue::default(),
                    shutdown: false,
                    #[cfg(test)]
                    watch_sync_gen: 0,
                    #[cfg(test)]
                    applied_sync_gen: 0,
                    #[cfg(test)]
                    watched_dirs: BTreeSet::new(),
                    #[cfg(test)]
                    worker_exited: false,
                }),
                Condvar::new(),
            )),
            worker: None,
            last_desired: BTreeSet::new(),
            last_uncached_files: BTreeSet::new(),
            last_has_wake: false,
        }
    }

    pub(crate) fn sync_watches(
        &mut self,
        desired_dirs: BTreeSet<PathBuf>,
        uncached_files: BTreeSet<PathBuf>,
        wake_handle: Option<rune::AppHandle<State>>,
    ) {
        let has_wake = wake_handle.is_some();
        if desired_dirs == self.last_desired
            && uncached_files == self.last_uncached_files
            && has_wake == self.last_has_wake
        {
            return;
        }
        self.last_desired = desired_dirs.clone();
        self.last_uncached_files = uncached_files.clone();
        self.last_has_wake = has_wake;

        // Avoid spawning a background OS watcher thread until at least one directory or file is watched.
        if self.worker.is_none() && desired_dirs.is_empty() && uncached_files.is_empty() {
            let (lock, _) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.wake_handle = wake_handle;
            inner.desired_dirs.clear();
            inner.uncached_files.clear();
            inner.desired_dirty = false;
            return;
        }

        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.desired_dirs = desired_dirs;
        inner.uncached_files = uncached_files;
        inner.desired_dirty = true;
        inner.wake_handle = wake_handle;
        #[cfg(test)]
        {
            inner.watch_sync_gen = inner.watch_sync_gen.wrapping_add(1);
        }

        if self.worker.is_none() {
            let shared = Arc::clone(&self.shared);
            if let Ok(handle) = std::thread::Builder::new()
                .name("mdx-file-watcher".to_owned())
                .spawn(move || file_watcher_worker_loop(shared))
            {
                self.worker = Some(handle);
            }
        }
        cvar.notify_all();
    }

    pub(crate) fn drain_events(&self) -> Vec<WatcherEvent> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.completed.drain()
    }

    pub(crate) fn has_pending(&self) -> bool {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        !inner.completed.is_empty()
            || !inner.pending_events.is_empty()
            || inner.in_flight_enrichment
    }

    #[cfg(test)]
    pub(crate) fn push_completed_for_test(&self, events: impl IntoIterator<Item = WatcherEvent>) {
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        for event in events {
            inner.completed.push(event);
        }
        cvar.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn wait_synced(&self, timeout: Duration) -> bool {
        if self.worker.is_none() {
            return true;
        }
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        while inner.applied_sync_gen != inner.watch_sync_gen && !inner.worker_exited {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = cvar
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
        inner.applied_sync_gen == inner.watch_sync_gen
    }

    #[cfg(test)]
    pub(crate) fn wait_for_events(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        while inner.completed.is_empty() && !inner.worker_exited {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = cvar
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
        !inner.completed.is_empty()
    }
    #[cfg(test)]
    pub(crate) fn wait_for_event_where(
        &self,
        timeout: Duration,
        predicate: impl Fn(&WatcherEvent) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if inner.completed.queue.iter().any(&predicate) {
                return true;
            }
            if inner.worker_exited {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = cvar
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }

    #[cfg(test)]
    pub(crate) fn watched_dirs(&self) -> BTreeSet<PathBuf> {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .watched_dirs
            .clone()
    }
}

fn should_record_event_kind(kind: &EventKind) -> bool {
    !matches!(kind, EventKind::Access(_))
}

fn resolve_watch_dirs(
    mut desired_dirs: BTreeSet<PathBuf>,
    uncached_files: BTreeSet<PathBuf>,
) -> BTreeSet<PathBuf> {
    let raw_dirs: Vec<PathBuf> = desired_dirs.iter().cloned().collect();
    for dir in raw_dirs {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink())
            && let Ok(canon) = std::fs::canonicalize(&dir)
        {
            desired_dirs.insert(canon);
        }
    }
    for file in uncached_files {
        if std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink())
            && let Ok(canon) = std::fs::canonicalize(&file)
            && let Some(parent) = canon.parent().filter(|p| !p.as_os_str().is_empty())
        {
            desired_dirs.insert(parent.to_path_buf());
        }
    }
    desired_dirs
}

fn file_watcher_worker_loop(shared: Arc<(Mutex<FileWatcherInner>, Condvar)>) {
    let cb_shared = Arc::clone(&shared);
    let mut watcher =
        match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else {
                return;
            };
            if !should_record_event_kind(&event.kind) || event.paths.is_empty() {
                return;
            }
            let deadline = Instant::now() + WATCH_DEBOUNCE;
            let needs_rescan = event.need_rescan();
            let (lock, cvar) = &*cb_shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown {
                return;
            }
            for path in event.paths {
                inner
                    .pending_events
                    .entry(path)
                    .and_modify(|(d, r)| {
                        *d = deadline;
                        *r |= needs_rescan;
                    })
                    .or_insert((deadline, needs_rescan));
            }
            cvar.notify_all();
        }) {
            Ok(w) => w,
            Err(err) => {
                // Gracefully degrade to focus-based freshness checks on inotify/OS watch failures.
                eprintln!("mdx: file watcher unavailable: {err}");
                #[cfg(test)]
                {
                    let (lock, cvar) = &*shared;
                    let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
                    inner.worker_exited = true;
                    cvar.notify_all();
                }
                return;
            }
        };

    let mut active_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let (lock, cvar) = &*shared;

    loop {
        let reconcile_req = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown {
                break;
            }
            if inner.desired_dirty {
                inner.desired_dirty = false;
                #[cfg(test)]
                let sync_gen = inner.watch_sync_gen;
                #[cfg(not(test))]
                let sync_gen = 0u64;
                Some((
                    inner.desired_dirs.clone(),
                    inner.uncached_files.clone(),
                    sync_gen,
                ))
            } else {
                None
            }
        };

        if let Some((desired_dirs, uncached_files, _sync_gen)) = reconcile_req {
            let desired = resolve_watch_dirs(desired_dirs, uncached_files);
            let to_remove: Vec<PathBuf> = active_dirs.difference(&desired).cloned().collect();
            for dir in to_remove {
                let _ = watcher.unwatch(&dir);
                active_dirs.remove(&dir);
            }
            let to_add: Vec<PathBuf> = desired.difference(&active_dirs).cloned().collect();
            for dir in to_add {
                if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                    active_dirs.insert(dir);
                }
            }
            #[cfg(test)]
            {
                let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
                inner.watched_dirs = active_dirs.clone();
                inner.applied_sync_gen = _sync_gen;
                cvar.notify_all();
            }
            continue;
        }

        let ready_paths = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown {
                break;
            }
            if inner.desired_dirty {
                continue;
            }

            let now = Instant::now();
            let ready: Vec<(PathBuf, bool)> = inner
                .pending_events
                .iter()
                .filter_map(|(path, &(deadline, needs_rescan))| {
                    (deadline <= now).then_some((path.clone(), needs_rescan))
                })
                .collect();

            if !ready.is_empty() {
                for (path, _) in &ready {
                    inner.pending_events.remove(path);
                }
                inner.in_flight_enrichment = true;
                ready
            } else {
                if let Some(next_deadline) = inner.pending_events.values().map(|&(d, _)| d).min() {
                    let wait = next_deadline.saturating_duration_since(now);
                    drop(
                        cvar.wait_timeout(inner, wait)
                            .unwrap_or_else(|e| e.into_inner()),
                    );
                } else {
                    drop(cvar.wait(inner).unwrap_or_else(|e| e.into_inner()));
                }
                continue;
            }
        };

        // Probe canonical path, existence, and file/dir kind off-lock on the worker thread.
        let enriched: Vec<WatcherEvent> = ready_paths
            .into_iter()
            .map(|(path, needs_rescan)| {
                let mut ev = probe_watcher_event(path);
                ev.needs_rescan = needs_rescan;
                ev
            })
            .collect();

        let wake_to_notify = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.in_flight_enrichment = false;
            if inner.shutdown {
                cvar.notify_all();
                break;
            }
            for event in enriched {
                inner.completed.push(event);
            }
            cvar.notify_all();
            inner.wake_handle.clone()
        };

        if let Some(handle) = wake_to_notify {
            handle.update_if(|s, tx| s.apply_file_watcher_events(tx));
        }
    }

    drop(watcher);
    #[cfg(test)]
    {
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker_exited = true;
        cvar.notify_all();
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown = true;
            inner.pending_events.clear();
            inner.wake_handle = None;
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_event_queue_deduplicates_burst_in_o1_and_updates_metadata() {
        let mut queue = CompletedEventQueue::default();
        let unique_count = 5_000usize;
        let paths: Vec<PathBuf> = (0..unique_count)
            .map(|i| PathBuf::from(format!("/tmp/mdx-burst-{i}.md")))
            .collect();

        for p in &paths {
            queue.push(WatcherEvent {
                path: p.clone(),
                canonical_path: Some(p.clone()),
                exists: true,
                is_dir: false,
                needs_rescan: false,
            });
        }
        assert_eq!(queue.len(), unique_count);

        // Re-pushing duplicates updates existing entries in O(1) without growing the queue.
        for p in &paths {
            queue.push(WatcherEvent {
                path: p.clone(),
                canonical_path: None,
                exists: false,
                is_dir: false,
                needs_rescan: false,
            });
        }
        assert_eq!(queue.len(), unique_count);

        let drained = queue.drain();
        assert!(queue.is_empty());
        assert_eq!(drained.len(), unique_count);
        assert!(
            drained
                .iter()
                .all(|e| !e.exists && e.canonical_path.is_none())
        );
    }

    #[test]
    fn probe_watcher_event_reports_existence_kind_and_canonical_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file_path = dir.path().join("note.md");
        let sub_dir = dir.path().join("sub");
        let missing_path = dir.path().join("missing.md");
        std::fs::write(&file_path, "# hi\n").expect("write file");
        std::fs::create_dir(&sub_dir).expect("create subdir");

        let file_ev = probe_watcher_event(file_path.clone());
        assert!(file_ev.exists);
        assert!(!file_ev.is_dir);
        assert_eq!(
            file_ev.canonical_path,
            std::fs::canonicalize(&file_path).ok()
        );

        let dir_ev = probe_watcher_event(sub_dir.clone());
        assert!(dir_ev.exists);
        assert!(dir_ev.is_dir);
        assert_eq!(dir_ev.canonical_path, std::fs::canonicalize(&sub_dir).ok());

        let missing_ev = probe_watcher_event(missing_path);
        assert!(!missing_ev.exists);
        assert!(!missing_ev.is_dir);
        assert!(missing_ev.canonical_path.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn worker_resolves_symlinked_watch_targets_off_ui_thread() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let target_dir = dir.path().join("target_dir");
        let link_parent = dir.path().join("links");
        let target_subdir = dir.path().join("target_subdir");
        std::fs::create_dir(&target_dir).expect("create target_dir");
        std::fs::create_dir(&link_parent).expect("create link_parent");
        std::fs::create_dir(&target_subdir).expect("create target_subdir");

        let target_file = target_dir.join("real.md");
        std::fs::write(&target_file, "# Real\n").expect("write target");
        let file_symlink = link_parent.join("alias.md");
        symlink(&target_file, &file_symlink).expect("symlink file");

        let dir_symlink = link_parent.join("dir_alias");
        symlink(&target_subdir, &dir_symlink).expect("symlink dir");

        let mut watcher = FileWatcher::new();
        let before_canon = crate::windows::canonicalize_count_on_current_thread();

        let mut desired_dirs = BTreeSet::new();
        desired_dirs.insert(link_parent.clone());
        desired_dirs.insert(dir_symlink.clone());
        let mut uncached_files = BTreeSet::new();
        uncached_files.insert(file_symlink);

        watcher.sync_watches(desired_dirs, uncached_files, None);
        assert_eq!(
            crate::windows::canonicalize_count_on_current_thread(),
            before_canon,
            "sync_watches must not canonicalize on the UI thread"
        );
        assert!(
            watcher.wait_synced(Duration::from_secs(3)),
            "watcher worker should finish syncing symlinked targets"
        );

        let watched = watcher.watched_dirs();
        let target_dir_canon = std::fs::canonicalize(&target_dir).expect("canon target_dir");
        let target_subdir_canon =
            std::fs::canonicalize(&target_subdir).expect("canon target_subdir");
        assert!(
            watched.contains(&target_dir_canon),
            "worker should resolve uncached symlinked file's canonical parent directory"
        );
        assert!(
            watched.contains(&target_subdir_canon),
            "worker should resolve symlinked watched directory to its canonical target"
        );
    }
}
