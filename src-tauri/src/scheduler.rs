// Priority scheduler and CPU thread sizing for local ASR + translation inference.
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobResult<T> {
    Ok { value: T, wait_ms: u64, run_ms: u64 },
    Skipped,
}

/// True when a backend/device name indicates CPU execution (or unknown/not yet loaded).
pub fn is_cpu_backend(name: Option<&str>) -> bool {
    match name.map(str::trim) {
        None | Some("") => true,
        Some(s) => s.len() >= 3 && s[..3].eq_ignore_ascii_case("cpu"),
    }
}

/// Pick a safe CPU thread count for ggml-based engines (transcribe.cpp / llama.cpp).
/// Reserves one logical CPU for real-time audio capture and OS tasks when >= 2 CPUs exist.
pub fn resolve_threads(configured: usize, available: usize, math_cores: Option<usize>) -> usize {
    let avail = available.max(1);
    if configured > 0 {
        return configured.max(1);
    }
    let usable = avail.saturating_sub(1).max(1);
    if let Some(mc) = math_cores.filter(|&c| c > 0) {
        return mc.min(usable).clamp(1, 8);
    }
    if avail <= 4 {
        return usable;
    }
    (avail / 2).clamp(4, 8).min(usable)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    Asr,
    Mt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueKind {
    AsrControl,
    AsrLive,
    MtLive,
    AsrOffline,
    MtOffline,
}

impl QueueKind {
    fn lane(self) -> Lane {
        match self {
            QueueKind::AsrControl | QueueKind::AsrLive | QueueKind::AsrOffline => Lane::Asr,
            QueueKind::MtLive | QueueKind::MtOffline => Lane::Mt,
        }
    }
}

struct WaitingJob {
    kind: QueueKind,
    enqueued_at: Instant,
    permit_tx: oneshot::Sender<Option<u64>>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SchedulerStats {
    pub asr_running: bool,
    pub mt_running: bool,
    pub asr_live_queued: usize,
    pub mt_live_queued: usize,
    pub offline_queued: usize,
}

struct Inner {
    max_live_asr_queue: usize,
    max_live_mt_queue: usize,
    should_share_cpu: Arc<dyn Fn() -> bool + Send + Sync>,
    asr_control: VecDeque<WaitingJob>,
    asr_live: VecDeque<WaitingJob>,
    mt_live: VecDeque<WaitingJob>,
    asr_offline: VecDeque<WaitingJob>,
    mt_offline: VecDeque<WaitingJob>,
    asr_running: bool,
    mt_running: bool,
    active_partial_abort: Option<Arc<AtomicBool>>,
}

impl Inner {
    fn queue_mut(&mut self, kind: QueueKind) -> &mut VecDeque<WaitingJob> {
        match kind {
            QueueKind::AsrControl => &mut self.asr_control,
            QueueKind::AsrLive => &mut self.asr_live,
            QueueKind::MtLive => &mut self.mt_live,
            QueueKind::AsrOffline => &mut self.asr_offline,
            QueueKind::MtOffline => &mut self.mt_offline,
        }
    }

    fn abort_partial(&mut self) {
        if let Some(flag) = &self.active_partial_abort {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn pick_next(&mut self, allow_asr: bool, allow_mt: bool) -> Option<WaitingJob> {
        let order = [
            QueueKind::AsrControl,
            QueueKind::AsrLive,
            QueueKind::MtLive,
            QueueKind::AsrOffline,
            QueueKind::MtOffline,
        ];
        for kind in order {
            match kind.lane() {
                Lane::Asr if !allow_asr => continue,
                Lane::Mt if !allow_mt => continue,
                _ => {}
            }
            if let Some(job) = self.queue_mut(kind).pop_front() {
                return Some(job);
            }
        }
        None
    }

    /// Collects jobs ready to dispatch outside the lock.
    fn collect_ready(&mut self) -> Vec<(WaitingJob, Lane)> {
        let mut ready = Vec::new();
        let share = (self.should_share_cpu)();
        if share {
            if self.asr_running || self.mt_running {
                return ready;
            }
            if let Some(job) = self.pick_next(true, true) {
                let lane = job.kind.lane();
                match lane {
                    Lane::Asr => self.asr_running = true,
                    Lane::Mt => self.mt_running = true,
                }
                ready.push((job, lane));
            }
            return ready;
        }

        if !self.asr_running {
            if let Some(job) = self.pick_next(true, false) {
                self.asr_running = true;
                ready.push((job, Lane::Asr));
            }
        }
        if !self.mt_running {
            if let Some(job) = self.pick_next(false, true) {
                self.mt_running = true;
                ready.push((job, Lane::Mt));
            }
        }
        ready
    }
}

/// Coordinates ASR and translation jobs with strict priority, bounded live queues,
/// shared-CPU serialization, and cooperative cancellation of in-flight live previews.
#[derive(Clone)]
pub struct ComputeScheduler {
    inner: Arc<Mutex<Inner>>,
}

struct LaneGuard {
    scheduler: ComputeScheduler,
    lane: Lane,
    partial_token: Option<Arc<AtomicBool>>,
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        self.scheduler
            .release_lane(self.lane, self.partial_token.take());
    }
}

impl Default for ComputeScheduler {
    fn default() -> Self {
        Self::new(2, 2, Arc::new(|| true))
    }
}

impl ComputeScheduler {
    pub fn new(
        max_live_asr_queue: usize,
        max_live_mt_queue: usize,
        should_share_cpu: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                max_live_asr_queue: max_live_asr_queue.max(1),
                max_live_mt_queue: max_live_mt_queue.max(1),
                should_share_cpu,
                asr_control: VecDeque::new(),
                asr_live: VecDeque::new(),
                mt_live: VecDeque::new(),
                asr_offline: VecDeque::new(),
                mt_offline: VecDeque::new(),
                asr_running: false,
                mt_running: false,
                active_partial_abort: None,
            })),
        }
    }

    pub fn set_should_share_cpu(&self, f: Arc<dyn Fn() -> bool + Send + Sync>) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.should_share_cpu = f;
        }
        self.pump();
    }

    pub fn poke(&self) {
        self.pump();
    }

    pub fn stats(&self) -> SchedulerStats {
        let inner = self.inner.lock().unwrap();
        SchedulerStats {
            asr_running: inner.asr_running,
            mt_running: inner.mt_running,
            asr_live_queued: inner.asr_live.len(),
            mt_live_queued: inner.mt_live.len(),
            offline_queued: inner.asr_offline.len() + inner.mt_offline.len(),
        }
    }

    pub fn clear_live_mt(&self) -> usize {
        let drained: Vec<WaitingJob> = {
            let mut inner = self.inner.lock().unwrap();
            inner.mt_live.drain(..).collect()
        };
        let n = drained.len();
        for j in drained {
            let _ = j.permit_tx.send(None);
        }
        n
    }

    pub async fn enqueue_asr_control<T, F, Fut>(&self, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.abort_partial();
        }
        self.run_lossless(QueueKind::AsrControl, f).await
    }

    pub async fn enqueue_asr_live<T, F, Fut>(&self, f: F) -> JobResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let limit = {
            let mut inner = self.inner.lock().unwrap();
            inner.abort_partial();
            inner.max_live_asr_queue
        };
        self.run_bounded(QueueKind::AsrLive, limit, f).await
    }

    pub async fn enqueue_mt_live<T, F, Fut>(&self, f: F) -> JobResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let limit = self.inner.lock().unwrap().max_live_mt_queue;
        self.run_bounded(QueueKind::MtLive, limit, f).await
    }

    pub async fn enqueue_asr_offline<T, F, Fut>(&self, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        self.run_lossless(QueueKind::AsrOffline, f).await
    }

    pub async fn enqueue_mt_offline<T, F, Fut>(&self, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        self.run_lossless(QueueKind::MtOffline, f).await
    }

    /// Provisional live preview. Only runs when completely idle; cooperatively aborted if a final segment arrives.
    pub async fn try_asr_partial<T, F, Fut>(&self, f: F) -> JobResult<T>
    where
        F: FnOnce(Arc<AtomicBool>) -> Fut,
        Fut: Future<Output = T>,
    {
        let abort_flag = Arc::new(AtomicBool::new(false));
        {
            let mut inner = self.inner.lock().unwrap();
            let share = (inner.should_share_cpu)();
            let busy = inner.asr_running
                || (share && inner.mt_running)
                || !inner.asr_control.is_empty()
                || !inner.asr_live.is_empty()
                || !inner.asr_offline.is_empty()
                || (share && !inner.mt_live.is_empty());
            if busy {
                return JobResult::Skipped;
            }
            inner.asr_running = true;
            inner.active_partial_abort = Some(abort_flag.clone());
        }

        let _guard = LaneGuard {
            scheduler: self.clone(),
            lane: Lane::Asr,
            partial_token: Some(abort_flag.clone()),
        };

        if abort_flag.load(Ordering::SeqCst) {
            return JobResult::Skipped;
        }
        let started = Instant::now();
        let value = f(abort_flag.clone()).await;
        if abort_flag.load(Ordering::SeqCst) {
            JobResult::Skipped
        } else {
            JobResult::Ok {
                value,
                wait_ms: 0,
                run_ms: started.elapsed().as_millis() as u64,
            }
        }
    }

    async fn run_bounded<T, F, Fut>(&self, kind: QueueKind, limit: usize, f: F) -> JobResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let (tx, rx) = oneshot::channel();
        let mut evicted = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let q = inner.queue_mut(kind);
            while q.len() >= limit {
                if let Some(old) = q.pop_front() {
                    evicted.push(old);
                }
            }
            q.push_back(WaitingJob {
                kind,
                enqueued_at: Instant::now(),
                permit_tx: tx,
            });
        }
        for old in evicted {
            let _ = old.permit_tx.send(None);
        }
        self.pump();

        match rx.await {
            Ok(Some(wait_ms)) => {
                let _guard = LaneGuard {
                    scheduler: self.clone(),
                    lane: kind.lane(),
                    partial_token: None,
                };
                let started = Instant::now();
                let value = f().await;
                JobResult::Ok {
                    value,
                    wait_ms,
                    run_ms: started.elapsed().as_millis() as u64,
                }
            }
            _ => JobResult::Skipped,
        }
    }

    async fn run_lossless<T, F, Fut>(&self, kind: QueueKind, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            inner.queue_mut(kind).push_back(WaitingJob {
                kind,
                enqueued_at: Instant::now(),
                permit_tx: tx,
            });
        }
        self.pump();

        let _ = rx.await;
        let _guard = LaneGuard {
            scheduler: self.clone(),
            lane: kind.lane(),
            partial_token: None,
        };
        f().await
    }

    fn release_lane(&self, lane: Lane, partial_token: Option<Arc<AtomicBool>>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(tok) = partial_token {
                if inner
                    .active_partial_abort
                    .as_ref()
                    .is_some_and(|cur| Arc::ptr_eq(cur, &tok))
                {
                    inner.active_partial_abort = None;
                }
            }
            match lane {
                Lane::Asr => inner.asr_running = false,
                Lane::Mt => inner.mt_running = false,
            }
        }
        self.pump();
    }

    fn pump(&self) {
        loop {
            let ready = {
                let mut inner = self.inner.lock().unwrap();
                inner.collect_ready()
            };
            if ready.is_empty() {
                break;
            }
            let mut any_dropped = false;
            for (job, lane) in ready {
                let wait_ms = job.enqueued_at.elapsed().as_millis() as u64;
                if job.permit_tx.send(Some(wait_ms)).is_err() {
                    // Caller cancelled its future before acquiring permit: release lane and re-pump.
                    let mut inner = self.inner.lock().unwrap();
                    match lane {
                        Lane::Asr => inner.asr_running = false,
                        Lane::Mt => inner.mt_running = false,
                    }
                    any_dropped = true;
                }
            }
            if !any_dropped {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{sleep, Duration};

    #[test]
    fn cpu_detection_and_thread_sizing() {
        assert!(is_cpu_backend(None));
        assert!(is_cpu_backend(Some("cpu")));
        assert!(is_cpu_backend(Some("CPU: Apple M2")));
        assert!(!is_cpu_backend(Some("metal")));
        assert!(!is_cpu_backend(Some("vulkan")));

        assert_eq!(resolve_threads(6, 4, None), 6);
        assert_eq!(resolve_threads(0, 2, None), 1);
        assert_eq!(resolve_threads(0, 4, None), 3);
        assert_eq!(resolve_threads(0, 8, None), 4);
        assert_eq!(resolve_threads(0, 16, Some(6)), 6);
    }

    #[tokio::test]
    async fn bounded_live_queue_drops_oldest_and_aborts_partial() {
        let sched = ComputeScheduler::new(2, 2, Arc::new(|| true));
        let s1 = sched.clone();
        let partial_handle = tokio::spawn(async move {
            s1.try_asr_partial(|abort| async move {
                while !abort.load(Ordering::SeqCst) {
                    sleep(Duration::from_millis(5)).await;
                }
                "partial"
            })
            .await
        });
        sleep(Duration::from_millis(15)).await;

        let s2 = sched.clone();
        let j1 = tokio::spawn(async move { s2.enqueue_asr_live(|| async { 1 }).await });
        let s3 = sched.clone();
        let j2 = tokio::spawn(async move { s3.enqueue_asr_live(|| async { 2 }).await });
        let s4 = sched.clone();
        let j3 = tokio::spawn(async move { s4.enqueue_asr_live(|| async { 3 }).await });

        assert_eq!(partial_handle.await.unwrap(), JobResult::Skipped);
        // j1 was oldest waiting while partial was still winding down -> dropped when j3 arrived!
        assert_eq!(j1.await.unwrap(), JobResult::Skipped);
        assert!(matches!(j2.await.unwrap(), JobResult::Ok { value: 2, .. }));
        assert!(matches!(j3.await.unwrap(), JobResult::Ok { value: 3, .. }));
    }

    #[tokio::test]
    async fn shared_cpu_priority_order_and_concurrent_gpu_lanes_and_mt_clear() {
        use std::sync::atomic::AtomicUsize;

        // 1) Shared CPU mode serializes ASR + MT and strictly orders control > live ASR > live MT > offline ASR > offline MT.
        let sched = ComputeScheduler::new(4, 2, Arc::new(|| true));
        let (gate_tx, gate_rx) = oneshot::channel::<()>();
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let s_first = sched.clone();
        let o1 = order.clone();
        let a1 = active.clone();
        let p1 = peak.clone();
        let h_first = tokio::spawn(async move {
            s_first
                .enqueue_asr_live(|| async move {
                    let cur = a1.fetch_add(1, Ordering::SeqCst) + 1;
                    p1.fetch_max(cur, Ordering::SeqCst);
                    o1.lock().unwrap().push("asr-1");
                    let _ = gate_rx.await;
                    a1.fetch_sub(1, Ordering::SeqCst);
                })
                .await
        });
        sleep(Duration::from_millis(10)).await;

        let push_label = |label: &'static str,
                          o: Arc<Mutex<Vec<&'static str>>>,
                          a: Arc<AtomicUsize>,
                          p: Arc<AtomicUsize>| async move {
            let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(cur, Ordering::SeqCst);
            o.lock().unwrap().push(label);
            a.fetch_sub(1, Ordering::SeqCst);
        };

        let (s, o, a, p) = (sched.clone(), order.clone(), active.clone(), peak.clone());
        let h_off_asr = tokio::spawn(async move {
            s.enqueue_asr_offline(|| push_label("offline-asr", o, a, p))
                .await
        });
        let (s, o, a, p) = (sched.clone(), order.clone(), active.clone(), peak.clone());
        let h_off_mt = tokio::spawn(async move {
            s.enqueue_mt_offline(|| push_label("offline-mt", o, a, p))
                .await
        });
        let (s, o, a, p) = (sched.clone(), order.clone(), active.clone(), peak.clone());
        let h_mt =
            tokio::spawn(async move { s.enqueue_mt_live(|| push_label("live-mt", o, a, p)).await });
        let (s, o, a, p) = (sched.clone(), order.clone(), active.clone(), peak.clone());
        let h_asr2 =
            tokio::spawn(async move { s.enqueue_asr_live(|| push_label("asr-2", o, a, p)).await });
        let (s, o, a, p) = (sched.clone(), order.clone(), active.clone(), peak.clone());
        let h_ctrl =
            tokio::spawn(
                async move { s.enqueue_asr_control(|| push_label("ctrl", o, a, p)).await },
            );

        sleep(Duration::from_millis(10)).await;
        let _ = gate_tx.send(());
        let _ = tokio::join!(h_first, h_off_asr, h_off_mt, h_mt, h_asr2, h_ctrl);

        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(
            *order.lock().unwrap(),
            vec![
                "asr-1",
                "ctrl",
                "asr-2",
                "live-mt",
                "offline-asr",
                "offline-mt"
            ]
        );

        // 2) Separate GPU/CPU lanes run ASR and MT concurrently, and clear_live_mt drains waiting MT jobs.
        let dual = ComputeScheduler::new(2, 2, Arc::new(|| false));
        let both = Arc::new(AtomicBool::new(false));
        let asr_in = Arc::new(AtomicBool::new(false));
        let mt_in = Arc::new(AtomicBool::new(false));

        let (d1, b1, ai1, mi1) = (dual.clone(), both.clone(), asr_in.clone(), mt_in.clone());
        let ha = tokio::spawn(async move {
            d1.enqueue_asr_live(|| async move {
                ai1.store(true, Ordering::SeqCst);
                for _ in 0..10 {
                    if mi1.load(Ordering::SeqCst) {
                        b1.store(true, Ordering::SeqCst);
                    }
                    sleep(Duration::from_millis(2)).await;
                }
                ai1.store(false, Ordering::SeqCst);
            })
            .await
        });
        let (d2, b2, ai2, mi2) = (dual.clone(), both.clone(), asr_in.clone(), mt_in.clone());
        let hm = tokio::spawn(async move {
            d2.enqueue_mt_live(|| async move {
                mi2.store(true, Ordering::SeqCst);
                for _ in 0..10 {
                    if ai2.load(Ordering::SeqCst) {
                        b2.store(true, Ordering::SeqCst);
                    }
                    sleep(Duration::from_millis(2)).await;
                }
                mi2.store(false, Ordering::SeqCst);
            })
            .await
        });
        let d3 = dual.clone();
        let hm_wait = tokio::spawn(async move { d3.enqueue_mt_live(|| async { 42 }).await });
        sleep(Duration::from_millis(5)).await;
        assert_eq!(dual.clear_live_mt(), 1);
        assert_eq!(hm_wait.await.unwrap(), JobResult::Skipped);
        let _ = tokio::join!(ha, hm);
        assert!(both.load(Ordering::SeqCst));
    }
}
