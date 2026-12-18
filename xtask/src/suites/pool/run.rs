//! The watchdog loop: hires workers, waits for their messages or the next
//! deadline, and replaces the workers it gives up on.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use super::Jobs;
use super::watchdog::Watchdog;
use super::worker::{self, Message, Shared};
use crate::report::CaseBudget;

/// How one case ended on the pool. `wall` is wall time (until the watchdog
/// gave up, for a hang); `cpu` the case thread's CPU time.
#[derive(Debug)]
pub enum Finished<T> {
    /// The case returned `value` within its CPU budget.
    Done {
        value: T,
        cpu: Duration,
        wall: Duration,
    },
    /// The case ended but used more CPU time than its budget.
    OverCpu { cpu: Duration, wall: Duration },
    /// The case had not ended at the wall-time backstop.
    Hung { wall: Duration },
    /// The case panicked, or its CPU time could not be read: `message`.
    Failed { message: String, wall: Duration },
}

impl<T> Finished<T> {
    /// The wall time the case ran.
    pub fn wall(&self) -> Duration {
        match self {
            Self::Done { wall, .. }
            | Self::OverCpu { wall, .. }
            | Self::Hung { wall }
            | Self::Failed { wall, .. } => *wall,
        }
    }
}

/// Runs `work` on every case, at most `jobs` at once, and returns how each
/// ended, in the order of `cases`. Fails only when a worker thread cannot be
/// started.
pub fn run_cases<C, T, F>(
    cases: Vec<C>,
    work: F,
    jobs: Jobs,
    budget: CaseBudget,
) -> anyhow::Result<Vec<Finished<T>>>
where
    C: Send + Sync + 'static,
    T: Send + 'static,
    F: Fn(&C) -> T + Send + Sync + 'static,
{
    let total = cases.len();
    let shared = Arc::new(Shared {
        cases,
        work,
        next: AtomicUsize::new(0),
    });
    let (sender, messages) = mpsc::channel::<Message<T>>();
    let mut watchdog = Watchdog::new(total, budget);
    // The closure keeps `sender` alive, so the channel stays open while the
    // watchdog waits.
    let hire = |watchdog: &mut Watchdog<T>| {
        let (id, abandoned) = watchdog.enlist();
        worker::spawn(id, Arc::clone(&shared), abandoned, sender.clone())
    };
    for _ in 0..jobs.get().min(total) {
        hire(&mut watchdog)?;
    }
    while let Some(wait) = watchdog.wait(Instant::now()) {
        match messages.recv_timeout(wait) {
            Ok(message) => watchdog.record(message),
            // A deadline is due: `expire` below decides.
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("every case worker stopped before the cases ran out")
            }
        }
        for _ in 0..watchdog.expire(Instant::now()) {
            if shared.next.load(Ordering::Relaxed) < total {
                hire(&mut watchdog)?;
            }
        }
    }
    watchdog.into_results()
}
