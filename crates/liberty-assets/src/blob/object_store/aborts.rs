//! [`DetachedAborts`]: aborts of cancelled multipart uploads, each run as
//! its own task because nobody waits for it, at most
//! `max_detached_aborts` at once. Each holds up to one part of memory
//! until `object_store`'s retries end, so a flood of cancels against a
//! degraded store cannot grow memory without bound: past the limit the
//! parts are left to the bucket's `AbortIncompleteMultipartUpload` rule
//! (deploy/README.md), and the skip is logged.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::{Semaphore, TryAcquireError};

use crate::blob::BlobKey;

/// What [`DetachedAborts::spawn`] did with an abort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Detached {
    /// Running as its own task; it logs a failure itself.
    Spawned,
    /// Every slot was taken: not run, logged.
    Full,
    /// No Tokio runtime to run it on: not run, logged.
    NoRuntime,
}

/// The slots for detached aborts of one store.
#[derive(Debug, Clone)]
pub(in crate::blob) struct DetachedAborts {
    slots: Arc<Semaphore>,
}

impl DetachedAborts {
    /// `limit` aborts at once (0: none, every cancelled upload is left to
    /// the lifecycle rule).
    pub(in crate::blob) fn new(limit: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(limit.min(Semaphore::MAX_PERMITS))),
        }
    }

    /// Runs `abort` (of the upload to `key`) as its own task when a slot is
    /// free; the slot is held until it ends.
    pub(super) fn spawn<F>(&self, key: &BlobKey, abort: F) -> Detached
    where
        F: Future<Output = Result<(), ::object_store::Error>> + Send + 'static,
    {
        const LEFT: &str = "the bucket's lifecycle rule removes its parts";
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime,
            Err(no_runtime) => {
                tracing::warn!(
                    key = key.as_str(),
                    error = &no_runtime as &dyn std::error::Error,
                    "a cancelled multipart upload cannot be aborted outside a runtime; {LEFT}"
                );
                return Detached::NoRuntime;
            }
        };
        let slot = match Arc::clone(&self.slots).try_acquire_owned() {
            Ok(slot) => slot,
            Err(full @ (TryAcquireError::NoPermits | TryAcquireError::Closed)) => {
                tracing::warn!(
                    key = key.as_str(),
                    error = &full as &dyn std::error::Error,
                    "too many cancelled multipart uploads are being aborted; {LEFT}"
                );
                return Detached::Full;
            }
        };
        let key = key.clone();
        // Detached: the task logs its own outcome and frees its slot.
        runtime.spawn(async move {
            if let Err(abort) = abort.await {
                tracing::warn!(
                    key = key.as_str(),
                    error = &abort as &dyn std::error::Error,
                    "aborting a cancelled multipart upload failed; {LEFT}"
                );
            }
            drop(slot);
        });
        Detached::Spawned
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use liberty_core::Sha256Hex;

    use super::{Detached, DetachedAborts};
    use crate::blob::BlobKey;

    fn key() -> BlobKey {
        BlobKey::blob(&Sha256Hex::from_bytes([7; 32]))
    }

    #[tokio::test]
    async fn aborts_past_the_limit_are_left_to_the_lifecycle_rule() {
        let aborts = DetachedAborts::new(1);
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let first = aborts.spawn(&key(), async move {
            held.await.map_err(|closed| ::object_store::Error::Generic {
                store: "test",
                source: Box::new(closed),
            })
        });
        assert_eq!(first, Detached::Spawned);
        assert_eq!(aborts.spawn(&key(), async { Ok(()) }), Detached::Full);
        release.send(()).expect("the first abort is waiting");
        // The slot frees when the first task ends (polled for up to ~2 s).
        for _ in 0..400 {
            if aborts.slots.available_permits() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(aborts.spawn(&key(), async { Ok(()) }), Detached::Spawned);
    }

    #[test]
    fn without_a_runtime_nothing_is_spawned() {
        let aborts = DetachedAborts::new(1);
        assert_eq!(aborts.spawn(&key(), async { Ok(()) }), Detached::NoRuntime);
        assert_eq!(aborts.slots.available_permits(), 1);
    }
}
