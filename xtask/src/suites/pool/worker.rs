//! One worker thread of the pool: takes the next case index from a shared
//! counter, runs it, and tells the watchdog when it started and how it ended.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::Context as _;

use super::clock::thread_cpu;

/// Stack of a worker thread: the size of the main thread's stack on macOS
/// and Linux, so a deeply nested query that ran on the main thread before
/// the pool existed still fits (a spawned thread gets 2 MiB by default).
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// The cases and the work, shared by every worker of one run.
pub(super) struct Shared<C, F> {
    pub(super) cases: Vec<C>,
    pub(super) work: F,
    /// The index of the next case nobody has taken yet.
    pub(super) next: AtomicUsize,
}

/// What a worker tells the watchdog.
pub(super) enum Message<T> {
    Started {
        worker: usize,
        index: usize,
        at: Instant,
    },
    Ended {
        worker: usize,
        index: usize,
        /// The value and the CPU time the case used, or why there is none
        /// (a panic, an unreadable CPU clock).
        result: Result<(T, Duration), String>,
        /// The wall time the case took.
        wall: Duration,
    },
}

/// Starts worker `id`. It stops when the cases run out, when the watchdog
/// has gone, or, between cases, once `abandoned` is set.
pub(super) fn spawn<C, T, F>(
    id: usize,
    shared: Arc<Shared<C, F>>,
    abandoned: Arc<AtomicBool>,
    messages: mpsc::Sender<Message<T>>,
) -> anyhow::Result<()>
where
    C: Send + Sync + 'static,
    T: Send + 'static,
    F: Fn(&C) -> T + Send + Sync + 'static,
{
    // The handle is dropped: the watchdog never joins a worker, so a case
    // that hangs cannot hang the run (see the module header of `pool`).
    std::thread::Builder::new()
        .name(format!("case-worker-{id}"))
        .stack_size(STACK_BYTES)
        .spawn(move || work_loop(id, &shared, &abandoned, &messages))
        .with_context(|| format!("starting case worker {id}"))?;
    Ok(())
}

fn work_loop<C, T, F>(
    id: usize,
    shared: &Shared<C, F>,
    abandoned: &AtomicBool,
    messages: &mpsc::Sender<Message<T>>,
) where
    F: Fn(&C) -> T,
{
    while !abandoned.load(Ordering::Acquire) {
        let index = shared.next.fetch_add(1, Ordering::Relaxed);
        let Some(case) = shared.cases.get(index) else {
            return;
        };
        let at = Instant::now();
        let started = Message::Started {
            worker: id,
            index,
            at,
        };
        // A closed channel means the watchdog has returned: every case is
        // already decided, so there is nobody left to report to.
        if messages.send(started).is_err() {
            return;
        }
        let ended = Message::Ended {
            worker: id,
            index,
            result: run_one(&shared.work, case),
            wall: at.elapsed(),
        };
        if messages.send(ended).is_err() {
            return;
        }
    }
}

/// Runs `work` on `case` and measures the CPU time this thread spent on it.
fn run_one<C, T, F>(work: &F, case: &C) -> Result<(T, Duration), String>
where
    F: Fn(&C) -> T,
{
    let before = thread_cpu()?;
    let value = catch_unwind(AssertUnwindSafe(|| work(case)))
        .map_err(|payload| format!("the case panicked: {}", panic_text(&*payload)))?;
    let cpu = thread_cpu()?.saturating_sub(before);
    Ok((value, cpu))
}

/// The message of a panic payload (`panic!` with a literal or a format).
fn panic_text(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        return (*text).to_owned();
    }
    "panicked with a payload that is not a string".to_owned()
}
