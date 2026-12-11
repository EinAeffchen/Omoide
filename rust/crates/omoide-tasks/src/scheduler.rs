//! `app/main.py`'s task housekeeping and auto-scan scheduler: the stale-task
//! cleanup at startup and shutdown, `scheduled_scan_job` and
//! `configure_auto_scan_job` (APScheduler's interval job, emulated on a
//! timer thread).
//!
//! The job does not look at presentation mode: auto-scan keeps importing
//! while the gallery is read-only (PLAN.md §8.2, P3-10).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use omoide_config::ScanSettings;
use omoide_db::repo::{sa_datetime, tasks};

use crate::pipeline::{Followups, run_cleanup_and_chain};
use crate::processor::Context;
use crate::registry::Registry;
use crate::session::Session;

/// `misfire_grace_time=60`: a run more than a minute late is skipped.
pub const MISFIRE_GRACE: Duration = Duration::from_secs(60);

/// How far back `scheduled_scan_job` looks for an unfinished task.
const ACTIVE_WINDOW_HOURS: i64 = 6;

/// `_cleanup_tasks_on_startup`: running tasks left by a previous run are
/// cancelled, pending ones deleted, in one transaction. Python's lifespan
/// logs a failure as a warning and starts anyway.
pub fn cleanup_tasks_on_startup(s: &mut Session) -> sqlx::Result<(u64, u64)> {
    s.tx(|c| Box::pin(async move { tasks::cleanup_stale(c).await }))
}

/// `_cleanup_tasks_on_shutdown`: the same cleanup; a failure is only logged.
pub fn cleanup_tasks_on_shutdown(s: &mut Session) {
    if let Err(e) = cleanup_tasks_on_startup(s) {
        tracing::warn!("Task cleanup on shutdown failed: {e}");
    }
}

/// `scheduled_scan_job`: starts the chain with a new `clean_missing_files`
/// task unless a running or pending task was created in the last six hours
/// (`created_at` is UTC, F136). Returns the cleanup task's id,
/// `None` when the run was skipped or could not start.
pub fn scheduled_scan_job(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    followups: Followups<'_>,
) -> Option<String> {
    tracing::info!("Running scheduled cleanup and process chain...");
    let since =
        sa_datetime(chrono::Utc::now().naive_utc() - chrono::Duration::hours(ACTIVE_WINDOW_HOURS));
    let started = s.run(move |c| {
        Box::pin(async move {
            if tasks::active_since(c, &since).await?.is_some() {
                return Ok(None);
            }
            tasks::create(c, "clean_missing_files").await.map(Some)
        })
    });
    let task_id = match started {
        Ok(Some(id)) => id,
        Ok(None) => {
            tracing::info!("A processing task is already running. Skipping scheduled run.");
            return None;
        }
        Err(e) => {
            tracing::error!("Job \"scheduled_scan_job\" raised an exception: {e}");
            return None;
        }
    };
    if let Err(e) = run_cleanup_and_chain(s, ctx, registry, followups, &task_id) {
        tracing::error!("Job \"scheduled_scan_job\" raised an exception: {e}");
    }
    Some(task_id)
}

/// APScheduler's `IntervalTrigger(minutes=n)`: a zero interval becomes one
/// second. A negative one makes APScheduler fire in a tight loop of past
/// run times (F137); it is treated like zero here.
pub fn scan_interval(minutes: i64) -> Duration {
    match u64::try_from(minutes) {
        Ok(m) if m > 0 => Duration::from_secs(m.saturating_mul(60)),
        _ => Duration::from_secs(1),
    }
}

/// The job the scheduler runs; it opens its own session.
pub type Job = Arc<dyn Fn() + Send + Sync>;

struct Timer {
    interval: Duration,
    next_run: Instant,
}

#[derive(Default)]
struct State {
    timer: Option<Timer>,
    /// `max_instances=1`: a run is in progress.
    running: bool,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    job: Job,
    grace: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What a `set_interval` call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Rescheduled,
    Removed,
    Unchanged,
}

/// The `AsyncIOScheduler` with its single `scan_job`: the job runs every
/// interval counted from when it was (re)scheduled, on its own thread.
/// Defaults kept from APScheduler: a run that comes due while the previous
/// one is still going is skipped (`max_instances=1`), missed runs collapse
/// into one (`coalesce`), and a run later than the grace time is dropped.
pub struct AutoScanScheduler {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AutoScanScheduler {
    pub fn new(job: Job) -> AutoScanScheduler {
        AutoScanScheduler::with_grace(job, MISFIRE_GRACE)
    }

    fn with_grace(job: Job, grace: Duration) -> AutoScanScheduler {
        AutoScanScheduler {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                wake: Condvar::new(),
                job,
                grace,
            }),
            thread: Mutex::new(None),
        }
    }

    /// `configure_auto_scan_job`: matches the job to the scan settings, at
    /// startup and after every settings change. Turning it on or saving the
    /// settings restarts the countdown, as `reschedule_job` does.
    pub fn configure(&self, scan: &ScanSettings) {
        let minutes = scan.scan_interval_minutes;
        let interval = scan.auto_scan.then(|| scan_interval(minutes));
        match self.set_interval(interval) {
            Change::Removed => tracing::info!("Auto scan disabled; removed scheduled job."),
            Change::Unchanged => tracing::info!("Auto scan disabled; no scheduled job active."),
            Change::Rescheduled => tracing::info!(
                "Auto scan interval updated. Scan job now runs every {minutes} minutes."
            ),
            Change::Added => {
                tracing::info!("Auto scan enabled. Scan job scheduled every {minutes} minutes.")
            }
        }
    }

    /// Adds, reschedules (`Some`) or removes (`None`) the job; the next run
    /// is one interval from now.
    pub fn set_interval(&self, interval: Option<Duration>) -> Change {
        let change = {
            let mut st = self.shared.lock();
            let had = st.timer.is_some();
            st.timer = interval.map(|interval| Timer {
                interval,
                next_run: after(Instant::now(), interval),
            });
            match (had, interval.is_some()) {
                (true, true) => Change::Rescheduled,
                (false, true) => Change::Added,
                (true, false) => Change::Removed,
                (false, false) => Change::Unchanged,
            }
        };
        if interval.is_some() {
            self.start();
        }
        self.shared.wake.notify_all();
        change
    }

    /// Whether the job is scheduled.
    pub fn is_scheduled(&self) -> bool {
        self.shared.lock().timer.is_some()
    }

    /// Whether a run is in progress.
    pub fn is_running(&self) -> bool {
        self.shared.lock().running
    }

    fn start(&self) {
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if thread.is_none() {
            let shared = self.shared.clone();
            *thread = Some(std::thread::spawn(move || timer_loop(&shared)));
            tracing::info!("Scheduler started for auto scan job management.");
        }
    }
}

impl Drop for AutoScanScheduler {
    /// Stops the timer; a run in progress finishes on its own thread.
    fn drop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.wake.notify_all();
        let thread = self.thread.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = thread.take() {
            let _ = t.join();
        }
    }
}

/// `t + d`, saturating far in the future instead of overflowing.
fn after(t: Instant, d: Duration) -> Instant {
    t.checked_add(d)
        .or_else(|| t.checked_add(Duration::from_secs(100 * 365 * 86_400)))
        .unwrap_or(t)
}

fn timer_loop(shared: &Arc<Shared>) {
    let mut st = shared.lock();
    loop {
        if st.shutdown {
            return;
        }
        let now = Instant::now();
        let Some(timer) = st.timer.as_mut() else {
            st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        if now < timer.next_run {
            let wait = timer.next_run - now;
            st = shared
                .wake
                .wait_timeout(st, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            continue;
        }
        // coalesce: only the latest due run time counts
        let behind = (now - timer.next_run).as_nanos() / timer.interval.as_nanos().max(1);
        let skipped = u32::try_from(behind).unwrap_or(u32::MAX);
        let due = after(timer.next_run, timer.interval.saturating_mul(skipped));
        timer.next_run = after(due, timer.interval);
        let late = now.saturating_duration_since(due);
        if late > shared.grace {
            tracing::warn!("Run time of job \"scheduled_scan_job\" was missed by {late:?}");
            continue;
        }
        if st.running {
            tracing::warn!(
                "Execution of job \"scheduled_scan_job\" skipped: maximum number of running instances reached (1)"
            );
            continue;
        }
        st.running = true;
        let worker = shared.clone();
        std::thread::spawn(move || {
            if catch_unwind(AssertUnwindSafe(|| (worker.job)())).is_err() {
                tracing::error!("Job \"scheduled_scan_job\" raised an exception");
            }
            worker.lock().running = false;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counting(delay: Duration) -> (Arc<AtomicUsize>, Job) {
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        let job: Job = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(delay);
        });
        (runs, job)
    }

    fn wait_for(f: impl Fn() -> bool, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        f()
    }

    #[test]
    fn interval_like_apscheduler() {
        assert_eq!(scan_interval(15), Duration::from_secs(900));
        assert_eq!(scan_interval(0), Duration::from_secs(1));
        assert_eq!(scan_interval(-5), Duration::from_secs(1));
        assert!(scan_interval(i64::MAX) > Duration::from_secs(1));
    }

    #[test]
    fn first_run_after_one_interval_and_repeats() {
        let (runs, job) = counting(Duration::ZERO);
        let sched = AutoScanScheduler::new(job);
        let before = Instant::now();
        assert_eq!(
            sched.set_interval(Some(Duration::from_millis(80))),
            Change::Added
        );
        assert!(
            sched.shared.lock().timer.as_ref().unwrap().next_run
                >= before + Duration::from_millis(80),
            "first deadline is one interval away"
        );
        assert!(wait_for(
            || runs.load(Ordering::SeqCst) >= 3,
            Duration::from_secs(5)
        ));
    }

    #[test]
    fn remove_and_reschedule() {
        let (runs, job) = counting(Duration::ZERO);
        let sched = AutoScanScheduler::new(job);
        assert_eq!(sched.set_interval(None), Change::Unchanged);
        assert_eq!(
            sched.set_interval(Some(Duration::from_secs(3600))),
            Change::Added
        );
        assert_eq!(sched.set_interval(None), Change::Removed);
        assert!(!sched.is_scheduled());
        assert_eq!(runs.load(Ordering::SeqCst), 0);

        // rescheduling restarts the countdown
        sched.set_interval(Some(Duration::from_secs(3600)));
        let previous = sched.shared.lock().timer.as_ref().unwrap().next_run;
        let before = Instant::now();
        assert_eq!(
            sched.set_interval(Some(Duration::from_secs(7200))),
            Change::Rescheduled
        );
        let next = sched.shared.lock().timer.as_ref().unwrap().next_run;
        assert!(next >= before + Duration::from_secs(7200));
        assert!(next > previous);
        assert_eq!(runs.load(Ordering::SeqCst), 0, "countdown restarted");
        sched.shared.lock().timer.as_mut().unwrap().next_run = Instant::now();
        sched.shared.wake.notify_all();
        assert!(wait_for(
            || runs.load(Ordering::SeqCst) >= 1,
            Duration::from_secs(5)
        ));
    }

    #[test]
    fn overlapping_runs_are_skipped() {
        // Keep the first job blocked while two more runs become due. Sleeping
        // for a fixed job duration races with the next legitimate run on busy
        // hosts, even when the scheduler correctly prevents overlapping work.
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        let (release, receiver) = std::sync::mpsc::channel::<()>();
        let receiver = Mutex::new(receiver);
        let job: Job = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = receiver.lock().unwrap().recv();
        });
        let sched = AutoScanScheduler::new(job);
        sched.set_interval(Some(Duration::from_millis(100)));
        assert!(wait_for(
            || runs.load(Ordering::SeqCst) == 1,
            Duration::from_secs(5)
        ));
        for _ in 0..2 {
            {
                let mut st = sched.shared.lock();
                let timer = st.timer.as_mut().unwrap();
                timer.interval = Duration::from_secs(3600);
                timer.next_run = Instant::now() - Duration::from_secs(1);
            }
            sched.shared.wake.notify_all();
            assert!(wait_for(
                || sched.shared.lock().timer.as_ref().unwrap().next_run > Instant::now(),
                Duration::from_secs(5)
            ));
            assert!(sched.is_running());
            assert_eq!(runs.load(Ordering::SeqCst), 1);
        }
        // Remove the timer before releasing the job, so a later valid run
        // cannot change the count between observing completion and asserting.
        sched.set_interval(None);
        release.send(()).unwrap();
        assert!(wait_for(|| !sched.is_running(), Duration::from_secs(5)));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn late_runs_coalesce_or_miss() {
        let (runs, job) = counting(Duration::ZERO);
        let sched = AutoScanScheduler::with_grace(job, Duration::from_secs(3600));
        let shared = sched.shared.clone();
        sched.set_interval(Some(Duration::from_secs(3600)));
        // hold the lock while the run time passes: the timer wakes up
        // late, as when APScheduler's event loop was blocked
        {
            let mut st = shared.lock();
            let timer = st.timer.as_mut().unwrap();
            timer.interval = Duration::from_secs(7200);
            timer.next_run = Instant::now() - Duration::from_secs(2 * 7200 + 3601);
        }
        shared.wake.notify_all();
        // Three due runs coalesce to one, 3601 seconds late, beyond the grace.
        assert!(wait_for(
            || shared.lock().timer.as_ref().unwrap().next_run > Instant::now(),
            Duration::from_secs(5)
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 0, "missed");
        // Several due runs within the grace coalesce into a single execution.
        shared.lock().timer.as_mut().unwrap().next_run =
            Instant::now() - Duration::from_secs(2 * 7200 + 1800);
        shared.wake.notify_all();
        assert!(wait_for(
            || runs.load(Ordering::SeqCst) == 1,
            Duration::from_secs(5)
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panicking_job_keeps_the_schedule() {
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        let job: Job = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            panic!("boom");
        });
        let sched = AutoScanScheduler::new(job);
        sched.set_interval(Some(Duration::from_millis(30)));
        assert!(wait_for(
            || runs.load(Ordering::SeqCst) >= 2,
            Duration::from_secs(5)
        ));
    }
}
