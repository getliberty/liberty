//! Blocking bridge: the evaluator is synchronous; each source call
//! `block_on`s the async SQL (task R2).

use std::future::Future;

use tokio::runtime::Handle;

/// The runtime the source's SQL runs on, entered from the evaluator's
/// thread.
#[derive(Debug, Clone)]
pub(crate) struct Bridge(Handle);

impl Bridge {
    pub(crate) fn new(runtime: Handle) -> Self {
        Self(runtime)
    }

    /// Runs `future` to completion on the runtime, from a blocking thread
    /// (`spawn_blocking`, where the evaluator runs) or a multi-thread
    /// runtime worker (`block_in_place` hands the worker's other tasks to
    /// another worker first).
    ///
    /// # Panics
    ///
    /// On a current-thread runtime's own thread (`#[tokio::test]` without
    /// `spawn_blocking`, or a `current_thread` server): blocking there
    /// would stall every task of that runtime, so tokio refuses. That is a
    /// wiring bug, not a request failure; tokio offers no way to ask
    /// whether a thread may block, so it cannot be a typed error.
    pub(crate) fn block_on<F: Future>(&self, future: F) -> F::Output {
        tokio::task::block_in_place(|| self.0.block_on(future))
    }

    /// Drops `value` inside the runtime context: a pooled connection goes
    /// back to its pool through a spawned task, which needs the runtime
    /// even when the source is dropped outside of it.
    pub(crate) fn drop_within<T>(&self, value: T) {
        let context = self.0.enter();
        drop(value);
        drop(context);
    }
}

#[cfg(test)]
mod tests {
    use super::Bridge;

    #[tokio::test]
    async fn a_blocking_thread_runs_the_future() {
        let bridge = Bridge::new(tokio::runtime::Handle::current());
        let result = tokio::task::spawn_blocking(move || bridge.block_on(async { 1 }))
            .await
            .unwrap();
        assert_eq!(result, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_multi_thread_worker_runs_the_future() {
        let bridge = Bridge::new(tokio::runtime::Handle::current());
        assert_eq!(bridge.block_on(async { 1 }), 1);
    }

    #[tokio::test]
    #[should_panic(expected = "multi-threaded runtime")]
    async fn a_current_thread_runtime_task_panics() {
        let bridge = Bridge::new(tokio::runtime::Handle::current());
        bridge.block_on(async { 1 });
    }
}
