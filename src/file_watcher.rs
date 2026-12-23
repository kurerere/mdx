use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};

use crate::app::State;

/// Debounce window for coalescing bursts of OS filesystem events per path.
pub(crate) const WATCH_DEBOUNCE: Duration = Duration::from_millis(125);

struct FileWatcherInner {
    desired_dirs: BTreeSet<PathBuf>,
    desired_dirty: bool,
    wake_handle: Option<rune::AppHandle<State>>,
    pending_events: BTreeMap<PathBuf, Instant>,
    completed: VecDeque<PathBuf>,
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
                    desired_dirty: false,
                    wake_handle: None,
                    pending_events: BTreeMap::new(),
                    completed: VecDeque::new(),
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
            last_has_wake: false,
        }
    }

    pub(crate) fn sync_watches(
        &mut self,
        desired_dirs: BTreeSet<PathBuf>,
        wake_handle: Option<rune::AppHandle<State>>,
    ) {
        let has_wake = wake_handle.is_some();
        if desired_dirs == self.last_desired && has_wake == self.last_has_wake {
            return;
        }
        self.last_desired = desired_dirs.clone();
        self.last_has_wake = has_wake;

        // Avoid spawning a background OS watcher thread until at least one directory is watched.
        if self.worker.is_none() && desired_dirs.is_empty() {
            let (lock, _) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.wake_handle = wake_handle;
            inner.desired_dirs.clear();
            inner.desired_dirty = false;
            return;
        }

        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.desired_dirs = desired_dirs;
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

    pub(crate) fn drain_events(&self) -> Vec<PathBuf> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.completed.drain(..).collect()
    }

    pub(crate) fn has_pending(&self) -> bool {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        !inner.completed.is_empty() || !inner.pending_events.is_empty()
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
            let (lock, cvar) = &*cb_shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown {
                return;
            }
            for path in event.paths {
                inner.pending_events.insert(path, deadline);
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
                Some((inner.desired_dirs.clone(), sync_gen))
            } else {
                None
            }
        };

        if let Some((desired, _sync_gen)) = reconcile_req {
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

        let wake_to_notify = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown {
                break;
            }
            if inner.desired_dirty {
                continue;
            }

            let now = Instant::now();
            let ready: Vec<PathBuf> = inner
                .pending_events
                .iter()
                .filter_map(|(path, deadline)| (*deadline <= now).then_some(path.clone()))
                .collect();

            if !ready.is_empty() {
                for path in ready {
                    inner.pending_events.remove(&path);
                    if !inner.completed.contains(&path) {
                        inner.completed.push_back(path);
                    }
                }
                cvar.notify_all();
                inner.wake_handle.clone()
            } else {
                if let Some(next_deadline) = inner.pending_events.values().min().copied() {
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
