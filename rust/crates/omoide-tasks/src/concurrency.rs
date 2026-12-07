//! `app/concurrency.py`: the process-wide heavy-write lock that serializes
//! long batch writers, acquired with cooperative cancellation.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

static HELD: Mutex<bool> = Mutex::new(false);
static RELEASED: Condvar = Condvar::new();

const POLL: Duration = Duration::from_millis(500);
const LOG_EVERY: Duration = Duration::from_secs(10);

/// Holds the lock until dropped.
#[derive(Debug)]
pub struct HeavyWriteGuard {
    _private: (),
}

impl Drop for HeavyWriteGuard {
    fn drop(&mut self) {
        *HELD.lock().unwrap_or_else(|e| e.into_inner()) = false;
        RELEASED.notify_one();
    }
}

/// `heavy_writer(name=…, cancelled=…)`: waits for the lock, polling
/// `cancelled` every 0.5 s; `None` when cancelled while waiting.
///
/// Python's lock is an `RLock`; no task takes it twice, so this one is not
/// reentrant (a second acquire on the same thread would wait).
pub fn heavy_writer(name: &str, cancelled: impl Fn() -> bool) -> Option<HeavyWriteGuard> {
    let started = Instant::now();
    let mut last_log = Instant::now();
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !*held {
            *held = true;
            let waited = started.elapsed();
            if waited >= POLL {
                tracing::info!(
                    "Acquired heavy DB lock for '{name}' after {:.1}s of waiting.",
                    waited.as_secs_f64()
                );
            }
            return Some(HeavyWriteGuard { _private: () });
        }
        let (guard, timeout) = RELEASED
            .wait_timeout(held, POLL)
            .unwrap_or_else(|e| e.into_inner());
        held = guard;
        if timeout.timed_out() || *held {
            drop(held);
            if cancelled() {
                tracing::info!(
                    "Aborting lock wait for '{name}' due to cancellation after {:.1}s.",
                    started.elapsed().as_secs_f64()
                );
                return None;
            }
            if last_log.elapsed() >= LOG_EVERY {
                tracing::info!(
                    "Waiting for heavy DB lock for '{name}' ({:.1}s so far)",
                    started.elapsed().as_secs_f64()
                );
                last_log = Instant::now();
            }
            held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn waits_and_cancels() {
        let guard = heavy_writer("a", || false).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = Arc::clone(&cancel);
        let waiter =
            std::thread::spawn(move || heavy_writer("b", || c2.load(Ordering::SeqCst)).is_some());
        std::thread::sleep(Duration::from_millis(700));
        cancel.store(true, Ordering::SeqCst);
        assert!(!waiter.join().unwrap(), "cancelled wait gives up");
        drop(guard);
        let again = std::thread::spawn(|| heavy_writer("c", || false).is_some());
        assert!(again.join().unwrap());
    }
}
