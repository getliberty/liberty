//! [`Tailers`]: the node's running tailers by dataset id. A tailer leaves
//! on exit (`Tailers::retire`), so the map holds only datasets with
//! listeners, plus, for `ListenLimits::halt_retry`, a halted dataset's
//! reason. Human review: concurrency.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::HaltReason;
use crate::tail::actor::Tailer;

/// The node's tailers, by dataset id.
pub(crate) struct Tailers(Mutex<HashMap<i32, Slot>>);

/// A dataset's entry: its running tailer, or why and when the last one
/// halted.
enum Slot {
    Running(Tailer),
    Halted(HaltReason, Instant),
}

impl Tailers {
    pub(crate) fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<i32, Slot>> {
        // A panic while holding this lock leaves only handles behind:
        // still a valid map.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the tailer of dataset `id`, or all of them.
    pub(crate) fn wake(&self, id: Option<i32>) {
        let tailers = self.lock();
        let wake = |slot: &Slot| {
            if let Slot::Running(tailer) = slot {
                tailer.wake.notify_one();
            }
        };
        match id {
            Some(id) => tailers.get(&id).into_iter().for_each(wake),
            None => tailers.values().for_each(wake),
        }
    }

    /// The running tailer of dataset `id`; `None` when none runs; `Err`
    /// while a halted one's `retry` wait runs.
    pub(crate) fn running(&self, id: i32, retry: Duration) -> Result<Option<Tailer>, HaltReason> {
        match self.lock().get(&id) {
            Some(Slot::Running(tailer)) if !tailer.commands.is_closed() => Ok(Some(tailer.clone())),
            Some(Slot::Halted(reason, at)) if at.elapsed() < retry => Err(reason.clone()),
            Some(Slot::Running(_) | Slot::Halted(..)) | None => Ok(None),
        }
    }

    /// The running tailer of dataset `id`, or the one `spawn` starts when
    /// none runs (another request may have started one meanwhile).
    pub(crate) fn install(&self, id: i32, spawn: impl FnOnce() -> Tailer) -> Tailer {
        let mut tailers = self.lock();
        if let Some(Slot::Running(current)) = tailers.get(&id)
            && !current.commands.is_closed()
        {
            return current.clone();
        }
        let tailer = spawn();
        tailers.insert(id, Slot::Running(tailer.clone()));
        tailer
    }

    /// Removes `tailer` of dataset `id`, which stopped (unless another
    /// replaced it meanwhile); a halted one leaves its reason.
    pub(crate) fn retire(&self, id: i32, tailer: &Tailer, halted: Option<HaltReason>) {
        let mut tailers = self.lock();
        if !matches!(tailers.get(&id), Some(Slot::Running(current)) if current.same(tailer)) {
            return;
        }
        match halted {
            Some(reason) => {
                tailers.insert(id, Slot::Halted(reason, Instant::now()));
            }
            None => {
                tailers.remove(&id);
            }
        }
    }
}
