//! The watchdog's book: which worker runs which case since when, how each
//! case ended, and which workers it gave up on.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::Finished;
use super::worker::Message;
use crate::report::CaseBudget;

pub(super) struct Watchdog<T> {
    budget: CaseBudget,
    /// How each case ended, by case index; `None` while undecided.
    results: Vec<Option<Finished<T>>>,
    decided: usize,
    /// Worker id → the case it runs and when that case started.
    running: HashMap<usize, (usize, Instant)>,
    /// Per worker id: set once the watchdog gave up on that worker.
    abandoned: Vec<Arc<AtomicBool>>,
}

impl<T> Watchdog<T> {
    pub(super) fn new(cases: usize, budget: CaseBudget) -> Self {
        Self {
            budget,
            results: std::iter::repeat_with(|| None).take(cases).collect(),
            decided: 0,
            running: HashMap::new(),
            abandoned: Vec::new(),
        }
    }

    /// A new worker's id and the flag that tells it to stop.
    pub(super) fn enlist(&mut self) -> (usize, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        self.abandoned.push(Arc::clone(&flag));
        (self.abandoned.len() - 1, flag)
    }

    /// How long to wait for the next message before checking the deadlines
    /// again; `None` once every case is decided. `O(workers)`.
    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        if self.decided == self.results.len() {
            return None;
        }
        let backstop = self.budget.wall();
        let earliest = self.running.values().map(|(_, at)| *at).min();
        Some(earliest.map_or(backstop, |at| {
            (at + backstop).saturating_duration_since(now)
        }))
    }

    pub(super) fn record(&mut self, message: Message<T>) {
        match message {
            Message::Started { worker, index, at } => {
                self.running.insert(worker, (index, at));
            }
            Message::Ended {
                worker,
                index,
                result,
                wall,
            } => {
                if self.running.get(&worker).is_some_and(|(i, _)| *i == index) {
                    self.running.remove(&worker);
                }
                // A case that ended is judged on its CPU time only, so the
                // verdict does not depend on load or on when the watchdog
                // woke up.
                let finished = match result {
                    Ok((_, cpu)) if cpu > self.budget.cpu() => Finished::OverCpu { cpu, wall },
                    Ok((value, cpu)) => Finished::Done { value, cpu, wall },
                    Err(message) => Finished::Failed { message, wall },
                };
                self.decide(index, finished);
            }
        }
    }

    /// Declares every running case past the wall-time backstop hung, tells
    /// its worker to stop, and returns how many workers it gave up on (to be
    /// replaced).
    pub(super) fn expire(&mut self, now: Instant) -> usize {
        let backstop = self.budget.wall();
        let late: Vec<(usize, usize, Duration)> = self
            .running
            .iter()
            .map(|(&worker, &(index, at))| (worker, index, now.saturating_duration_since(at)))
            .filter(|(_, _, wall)| *wall >= backstop)
            .collect();
        for &(worker, index, wall) in &late {
            self.running.remove(&worker);
            self.abandoned[worker].store(true, Ordering::Release);
            self.decide(index, Finished::Hung { wall });
        }
        late.len()
    }

    /// The results in case order, once [`Self::wait`] returned `None`.
    pub(super) fn into_results(self) -> anyhow::Result<Vec<Finished<T>>> {
        self.results
            .into_iter()
            .enumerate()
            .map(|(index, result)| {
                result.ok_or_else(|| anyhow::anyhow!("case {index} was never decided"))
            })
            .collect()
    }

    /// The first verdict on a case stands: a late `Ended` of a case already
    /// declared hung is dropped on purpose, the hang is what the run reports.
    fn decide(&mut self, index: usize, finished: Finished<T>) {
        if let Some(slot) = self.results.get_mut(index).filter(|slot| slot.is_none()) {
            *slot = Some(finished);
            self.decided += 1;
        }
    }
}
