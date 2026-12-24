use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
#[cfg(test)]
use std::time::Duration;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) trait WorkerQueue<Job>: Default + Send + 'static {
    fn pop_next(&mut self) -> Option<Job>;
    fn is_empty(&self) -> bool;
    fn clear_pending(&mut self);
}

impl<Job: Send + 'static> WorkerQueue<Job> for VecDeque<Job> {
    fn pop_next(&mut self) -> Option<Job> {
        self.pop_front()
    }
    fn is_empty(&self) -> bool {
        VecDeque::is_empty(self)
    }
    fn clear_pending(&mut self) {
        self.clear();
    }
}

impl<Job: Send + 'static> WorkerQueue<Job> for Option<Job> {
    fn pop_next(&mut self) -> Option<Job> {
        self.take()
    }
    fn is_empty(&self) -> bool {
        self.is_none()
    }
    fn clear_pending(&mut self) {
        *self = None;
    }
}

impl<K: Ord + Send + 'static, Job: Send + 'static> WorkerQueue<Job> for BTreeMap<K, Job> {
    fn pop_next(&mut self) -> Option<Job> {
        self.pop_first().map(|(_, job)| job)
    }
    fn is_empty(&self) -> bool {
        BTreeMap::is_empty(self)
    }
    fn clear_pending(&mut self) {
        self.clear();
    }
}

pub(crate) trait WorkerPolicy: Sized + 'static {
    type Queue: WorkerQueue<Self::Job>;
    type Job: Send + 'static;
    type EnqueueOutput;
    type Result: Send + 'static;
    type Wake: Send + 'static;

    const THREAD_NAME: &'static str;
    const CLEAR_PENDING_ON_DROP: bool;
    const WAKE_ON_FALLBACK: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) -> Self::EnqueueOutput;
    fn execute(_job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        unreachable!("WorkerPolicy must implement execute or execute_with_context")
    }
    fn execute_with_context(job: Self::Job, ctx: &WorkerContext<'_, Self>) {
        if let Some((result, wake)) = Self::execute(job) {
            ctx.emit(result, wake);
        }
    }
    fn should_record_result(_queue: &Self::Queue, _result: &Self::Result) -> bool {
        true
    }
    fn wake(_wake: Self::Wake) {}
}

pub(crate) struct WorkerContext<'a, P: WorkerPolicy> {
    shared: &'a SharedWorker<P>,
    cancel: &'a AtomicBool,
    is_fallback: bool,
}

impl<P: WorkerPolicy> WorkerContext<'_, P> {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn emit(&self, result: P::Result, wake: P::Wake) {
        {
            let mut inner = lock(&self.shared.0);
            inner.record_result(result);
        }
        self.shared.1.notify_all();
        if !self.is_fallback || P::WAKE_ON_FALLBACK {
            P::wake(wake);
        }
    }
}

struct WorkerInner<P: WorkerPolicy> {
    pending: P::Queue,
    completed: Vec<P::Result>,
    in_flight: bool,
    shutdown: bool,
    #[cfg(test)]
    jobs_completed: usize,
    #[cfg(test)]
    last_worker_thread_id: Option<std::thread::ThreadId>,
    #[cfg(test)]
    artificial_delay: Option<Duration>,
    #[cfg(test)]
    conflict_diffs_computed: usize,
}

impl<P: WorkerPolicy> WorkerInner<P> {
    fn record_result(&mut self, result: P::Result) {
        if P::should_record_result(&self.pending, &result) {
            self.completed.push(result);
        }
        #[cfg(test)]
        {
            self.jobs_completed += 1;
            self.last_worker_thread_id = Some(std::thread::current().id());
        }
    }
}

type SharedWorker<P> = Arc<(Mutex<WorkerInner<P>>, Condvar)>;

pub(crate) struct WorkerFlushHandle<P: WorkerPolicy> {
    shared: SharedWorker<P>,
}

impl<P: WorkerPolicy> Clone for WorkerFlushHandle<P> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<P: WorkerPolicy> WorkerFlushHandle<P> {
    pub(crate) fn flush(&self) {
        let mut inner = lock(&self.shared.0);
        while inner.in_flight || !inner.pending.is_empty() {
            inner = self.shared.1.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub(crate) struct SingleThreadWorker<P: WorkerPolicy> {
    shared: SharedWorker<P>,
    cancel: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    force_spawn_failure: bool,
}

impl<P: WorkerPolicy> Default for SingleThreadWorker<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: WorkerPolicy> SingleThreadWorker<P> {
    pub(crate) fn new() -> Self {
        let inner = WorkerInner {
            pending: P::Queue::default(),
            completed: Vec::new(),
            in_flight: false,
            shutdown: false,
            #[cfg(test)]
            jobs_completed: 0,
            #[cfg(test)]
            last_worker_thread_id: None,
            #[cfg(test)]
            artificial_delay: None,
            #[cfg(test)]
            conflict_diffs_computed: 0,
        };
        Self {
            shared: Arc::new((Mutex::new(inner), Condvar::new())),
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
            #[cfg(test)]
            force_spawn_failure: false,
        }
    }

    pub(crate) fn enqueue(&mut self, job: P::Job) -> P::EnqueueOutput {
        self.cancel.store(false, Ordering::Relaxed);
        let mut fallback = None;
        let output = {
            let mut inner = lock(&self.shared.0);
            let output = P::enqueue(&mut inner.pending, job);
            if self.worker.is_none() {
                let shared = Arc::clone(&self.shared);
                let cancel = Arc::clone(&self.cancel);
                #[cfg(test)]
                let fail = self.force_spawn_failure;
                #[cfg(not(test))]
                let fail = false;
                let spawned = if fail {
                    Err(std::io::Error::other("forced spawn failure"))
                } else {
                    std::thread::Builder::new()
                        .name(P::THREAD_NAME.to_owned())
                        .spawn(move || worker_loop(shared, cancel))
                };
                match spawned {
                    Ok(handle) => self.worker = Some(handle),
                    Err(_) => fallback = inner.pending.pop_next(),
                }
            }
            self.shared.1.notify_all();
            output
        };
        if let Some(job) = fallback {
            let ctx = WorkerContext {
                shared: &self.shared,
                cancel: &self.cancel,
                is_fallback: true,
            };
            P::execute_with_context(job, &ctx);
        }
        output
    }

    pub(crate) fn drain_completed(&self) -> Vec<P::Result> {
        std::mem::take(&mut lock(&self.shared.0).completed)
    }
    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        let inner = lock(&self.shared.0);
        inner.in_flight || !inner.pending.is_empty()
    }
    pub(crate) fn flush_handle(&self) -> WorkerFlushHandle<P> {
        WorkerFlushHandle {
            shared: Arc::clone(&self.shared),
        }
    }
    pub(crate) fn flush(&self) {
        if self.worker.is_some() {
            self.flush_handle().flush();
        }
    }
    pub(crate) fn has_worker(&self) -> bool {
        self.worker.is_some()
    }
    #[cfg(test)]
    pub(crate) fn jobs_completed(&self) -> usize {
        lock(&self.shared.0).jobs_completed
    }
    #[cfg(test)]
    pub(crate) fn conflict_diffs_computed(&self) -> usize {
        lock(&self.shared.0).conflict_diffs_computed
    }
    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        lock(&self.shared.0).last_worker_thread_id
    }
    #[cfg(test)]
    pub(crate) fn set_artificial_delay(&self, delay: Option<Duration>) {
        lock(&self.shared.0).artificial_delay = delay;
    }
    #[cfg(test)]
    pub(crate) fn set_force_spawn_failure(&mut self, fail: bool) {
        self.force_spawn_failure = fail;
    }
    #[cfg(test)]
    pub(crate) fn wait_for_completed_results(&self, min_count: usize) {
        let mut inner = lock(&self.shared.0);
        while inner.completed.len() < min_count && (inner.in_flight || !inner.pending.is_empty()) {
            inner = self.shared.1.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn worker_loop<P: WorkerPolicy>(shared: SharedWorker<P>, cancel: Arc<AtomicBool>) {
    loop {
        #[cfg(test)]
        let mut delay: Option<Duration> = None;
        let job = {
            let mut inner = lock(&shared.0);
            loop {
                if let Some(job) = inner.pending.pop_next() {
                    inner.in_flight = true;
                    #[cfg(test)]
                    {
                        delay = inner.artificial_delay;
                    }
                    break Some(job);
                }
                if inner.shutdown {
                    break None;
                }
                inner = shared.1.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(job) = job else {
            break;
        };
        #[cfg(test)]
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        let ctx = WorkerContext {
            shared: &shared,
            cancel: &cancel,
            is_fallback: false,
        };
        #[cfg(test)]
        let diffs_before = crate::app::save_conflict_diff_compute_count_on_current_thread();
        P::execute_with_context(job, &ctx);
        #[cfg(test)]
        let diffs_delta = crate::app::save_conflict_diff_compute_count_on_current_thread()
            .saturating_sub(diffs_before);
        {
            let mut inner = lock(&shared.0);
            #[cfg(test)]
            {
                inner.conflict_diffs_computed += diffs_delta;
            }
            inner.in_flight = false;
            if inner.pending.is_empty() {
                shared.1.notify_all();
            }
        }
    }
}

impl<P: WorkerPolicy> Drop for SingleThreadWorker<P> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let Some(handle) = self.worker.take() else {
            return;
        };
        {
            let mut inner = lock(&self.shared.0);
            inner.shutdown = true;
            if P::CLEAR_PENDING_ON_DROP {
                inner.pending.clear_pending();
            }
            self.shared.1.notify_all();
        }
        let _ = handle.join();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::time::Duration;

    use super::{SingleThreadWorker, WorkerContext, WorkerPolicy};

    type TestJob = Box<dyn FnOnce() -> Option<(usize, Option<Arc<AtomicUsize>>)> + Send>;
    struct TestPolicy<const CLEAR: bool, const WAKE_FALLBACK: bool>;

    impl<const CLEAR: bool, const WAKE_FALLBACK: bool> WorkerPolicy
        for TestPolicy<CLEAR, WAKE_FALLBACK>
    {
        type Queue = VecDeque<TestJob>;
        type Job = TestJob;
        type EnqueueOutput = ();
        type Result = usize;
        type Wake = Option<Arc<AtomicUsize>>;
        const THREAD_NAME: &'static str = "mdx-test-worker";
        const CLEAR_PENDING_ON_DROP: bool = CLEAR;
        const WAKE_ON_FALLBACK: bool = WAKE_FALLBACK;

        fn enqueue(q: &mut Self::Queue, job: Self::Job) {
            q.push_back(job);
        }
        fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
            job()
        }
        fn wake(wake: Self::Wake) {
            if let Some(c) = wake {
                c.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn run_drop_policy<const CLEAR: bool>() -> Vec<usize> {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (s, r) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let (s2, r2, l1, l2) = (s.clone(), r.clone(), log.clone(), log.clone());
        let mut w = SingleThreadWorker::<TestPolicy<CLEAR, true>>::new();
        w.enqueue(Box::new(move || {
            s2.wait();
            r2.wait();
            l1.lock().unwrap().push(1);
            Some((1, None))
        }));
        w.enqueue(Box::new(move || {
            l2.lock().unwrap().push(2);
            Some((2, None))
        }));
        s.wait();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            r.wait();
        });
        drop(w);
        t.join().unwrap();
        log.lock().unwrap().clone()
    }

    #[test]
    fn lazy_spawn_wake_and_none_result() {
        let cur = std::thread::current().id();
        let mut w = SingleThreadWorker::<TestPolicy<true, true>>::new();
        assert!(!w.has_worker());
        w.flush();
        assert!(!w.has_worker());
        w.enqueue(Box::new(|| None));
        assert!(w.has_worker());
        w.flush();
        assert!(w.drain_completed().is_empty() && w.jobs_completed() == 0);
        assert_eq!(w.last_worker_thread_id(), None);

        let wakes = Arc::new(AtomicUsize::new(0));
        let wake = wakes.clone();
        w.enqueue(Box::new(move || Some((42, Some(wake)))));
        w.flush();
        assert_eq!(w.drain_completed(), vec![42]);
        assert!(w.jobs_completed() == 1 && w.last_worker_thread_id() != Some(cur));
        for _ in 0..50 {
            if wakes.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn synchronous_fallback_flush_drop_and_poison_recovery() {
        let cur = std::thread::current().id();
        let (wakes, silent) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (w_ref, s_ref) = (wakes.clone(), silent.clone());
        let mut w1 = SingleThreadWorker::<TestPolicy<true, true>>::new();
        w1.set_force_spawn_failure(true);
        w1.enqueue(Box::new(move || Some((7, Some(w_ref)))));
        assert!(!w1.has_worker() && w1.last_worker_thread_id() == Some(cur));
        assert!(w1.drain_completed() == vec![7] && wakes.load(Ordering::SeqCst) == 1);

        let mut w2 = SingleThreadWorker::<TestPolicy<true, false>>::new();
        w2.set_force_spawn_failure(true);
        w2.enqueue(Box::new(move || Some((9, Some(s_ref)))));
        assert!(w2.drain_completed() == vec![9] && silent.load(Ordering::SeqCst) == 0);

        let mut w3 = SingleThreadWorker::<TestPolicy<false, true>>::new();
        let handle = w3.flush_handle().clone();
        w3.set_artificial_delay(Some(Duration::from_millis(15)));
        w3.enqueue(Box::new(|| Some((1, None))));
        w3.enqueue(Box::new(|| Some((2, None))));
        std::thread::spawn(move || handle.flush()).join().unwrap();
        assert!(!w3.has_pending_or_in_flight() && w3.drain_completed() == vec![1, 2]);
        assert_eq!(run_drop_policy::<true>(), vec![1]);
        assert_eq!(run_drop_policy::<false>(), vec![1, 2]);

        let mut poisoned = SingleThreadWorker::<TestPolicy<true, true>>::new();
        let shared = poisoned.shared.clone();
        let _ = std::thread::spawn(move || {
            let _g = shared.0.lock().unwrap();
            panic!("poison worker mutex");
        })
        .join();
        assert!(poisoned.shared.0.is_poisoned());
        poisoned.enqueue(Box::new(|| Some((99, None))));
        poisoned.flush();
        assert!(poisoned.drain_completed() == vec![99] && poisoned.jobs_completed() == 1);
    }

    type StreamJob = Box<dyn FnOnce(&WorkerContext<'_, StreamPolicy>) + Send>;
    struct StreamPolicy;

    impl WorkerPolicy for StreamPolicy {
        type Queue = Option<StreamJob>;
        type Job = StreamJob;
        type EnqueueOutput = ();
        type Result = usize;
        type Wake = Option<Arc<AtomicUsize>>;
        const THREAD_NAME: &'static str = "mdx-stream-test-worker";
        const CLEAR_PENDING_ON_DROP: bool = true;

        fn enqueue(q: &mut Self::Queue, job: Self::Job) {
            *q = Some(job);
        }
        fn execute_with_context(job: Self::Job, ctx: &WorkerContext<'_, Self>) {
            job(ctx);
        }
        fn wake(wake: Self::Wake) {
            if let Some(c) = wake {
                c.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn streaming_emit_and_cooperative_cancellation() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Barrier::new(2));
        let (w1, r1) = (wakes.clone(), release.clone());
        let mut worker = SingleThreadWorker::<StreamPolicy>::new();
        worker.enqueue(Box::new(move |ctx| {
            assert!(!ctx.is_cancelled());
            ctx.emit(10, Some(w1.clone()));
            r1.wait();
            if !ctx.is_cancelled() {
                ctx.emit(20, Some(w1));
            }
        }));
        worker.wait_for_completed_results(1);
        let first_batch = worker.drain_completed();
        for _ in 0..100 {
            if wakes.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let first_wakes = wakes.load(Ordering::SeqCst);
        release.wait();
        assert_eq!(first_batch, vec![10]);
        assert_eq!(first_wakes, 1);
        worker.flush();
        assert_eq!(worker.drain_completed(), vec![20]);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);

        let started = Arc::new(Barrier::new(2));
        let observed_cancel = Arc::new(AtomicUsize::new(0));
        let (s2, oc2) = (started.clone(), observed_cancel.clone());
        worker.enqueue(Box::new(move |ctx| {
            s2.wait();
            while !ctx.is_cancelled() {
                std::thread::sleep(Duration::from_millis(2));
            }
            oc2.fetch_add(1, Ordering::SeqCst);
        }));
        started.wait();
        drop(worker);
        assert_eq!(observed_cancel.load(Ordering::SeqCst), 1);
    }
}
