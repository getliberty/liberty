//! Cancellable bounded SPSC queue bridging the blocking reader thread and
//! async or blocking consumers without drop-order deadlocks. Bounded by a
//! count and, for weighed items, by bytes: a producer waits while the
//! queue holds `max_bytes`, except that one item is always admitted into
//! an empty queue, so an entry larger than the budget passes alone.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use bytes::Bytes;
use tokio::sync::Notify;

use crate::Result;

/// The queue of the asset body the consumer is reading, if any.
pub(crate) type ActiveBodySlot = Arc<Mutex<Option<Arc<BoundedQueue<Result<Bytes>>>>>>;

#[derive(Debug)]
struct Inner<T> {
    /// Items with their weight in bytes.
    items: VecDeque<(T, u64)>,
    /// The sum of the queued items' weights.
    held: u64,
    producer_closed: bool,
    consumer_closed: bool,
    cancelled: bool,
}

/// What one receive under the lock found.
enum Attempt<'q, T> {
    /// The next item, or `None`: closed or cancelled with nothing left.
    Done(Option<T>),
    /// Nothing yet: the guard, to wait with.
    Wait(MutexGuard<'q, Inner<T>>),
}

/// Bounded queue with instant cancellation wakeup for both producer and consumer.
#[derive(Debug)]
pub(crate) struct BoundedQueue<T> {
    cap: usize,
    max_bytes: u64,
    state: Mutex<Inner<T>>,
    producer_cv: Condvar,
    consumer_cv: Condvar,
    consumer_notify: Notify,
}

impl<T> BoundedQueue<T> {
    /// A queue of at most `cap` items.
    pub(crate) fn new(cap: usize) -> Self {
        Self::with_bytes(cap, u64::MAX)
    }

    /// A queue of at most `cap` items weighing at most `max_bytes` in all
    /// (one heavier item passes alone).
    pub(crate) fn with_bytes(cap: usize, max_bytes: u64) -> Self {
        Self {
            cap: cap.max(1),
            max_bytes,
            state: Mutex::new(Inner {
                items: VecDeque::with_capacity(cap.max(1)),
                held: 0,
                producer_closed: false,
                consumer_closed: false,
                cancelled: false,
            }),
            producer_cv: Condvar::new(),
            consumer_cv: Condvar::new(),
            consumer_notify: Notify::new(),
        }
    }

    /// [`Self::send_weighed`] with no weight.
    pub(crate) fn send_blocking(&self, item: T) -> std::result::Result<(), T> {
        self.send_weighed(item, 0)
    }

    /// Blocks the producer thread until there is room for `item` of
    /// `bytes` (by count, and by bytes unless the queue is empty), the
    /// consumer closes, or [`Self::cancel`] is called. Returns `Err(item)`
    /// if closed/cancelled.
    pub(crate) fn send_weighed(&self, item: T, bytes: u64) -> std::result::Result<(), T> {
        let mut guard = self.lock();
        while !guard.consumer_closed && !guard.cancelled && self.is_full(&guard, bytes) {
            guard = self
                .producer_cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if guard.consumer_closed || guard.cancelled {
            return Err(item);
        }
        guard.held += bytes;
        guard.items.push_back((item, bytes));
        drop(guard);
        self.consumer_cv.notify_one();
        self.consumer_notify.notify_one();
        Ok(())
    }

    /// Receives the next item synchronously without a Tokio runtime.
    pub(crate) fn recv_blocking(&self) -> Option<T> {
        let mut guard = self.lock();
        loop {
            match self.try_recv(guard) {
                Attempt::Done(item) => return item,
                Attempt::Wait(held) => {
                    guard = self
                        .consumer_cv
                        .wait(held)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }

    /// Receives the next item asynchronously without blocking a Tokio worker.
    pub(crate) async fn recv_async(&self) -> Option<T> {
        loop {
            let notified = self.consumer_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.try_recv(self.lock()) {
                Attempt::Done(item) => return item,
                // Released before waiting: a guard is never held across `.await`.
                Attempt::Wait(guard) => drop(guard),
            }
            notified.await;
        }
    }

    pub(crate) fn is_consumer_closed(&self) -> bool {
        let guard = self.lock();
        guard.consumer_closed || guard.cancelled
    }

    pub(crate) fn close_producer(&self) {
        let mut guard = self.lock();
        guard.producer_closed = true;
        drop(guard);
        self.consumer_cv.notify_all();
        self.consumer_notify.notify_waiters();
    }

    pub(crate) fn close_consumer(&self) {
        let mut guard = self.lock();
        guard.consumer_closed = true;
        guard.items.clear();
        guard.held = 0;
        drop(guard);
        self.producer_cv.notify_all();
    }

    pub(crate) fn cancel(&self) {
        let mut guard = self.lock();
        guard.cancelled = true;
        drop(guard);
        self.producer_cv.notify_all();
        self.consumer_cv.notify_all();
        self.consumer_notify.notify_waiters();
    }

    /// Whether an item of `bytes` must wait. `O(1)`.
    fn is_full(&self, inner: &Inner<T>, bytes: u64) -> bool {
        inner.items.len() >= self.cap
            || (!inner.items.is_empty() && inner.held.saturating_add(bytes) > self.max_bytes)
    }

    /// One receive under `guard`, the one step both receivers share: the
    /// front item, its weight released and the producer woken; `None` once
    /// the producer closed or the queue was cancelled and nothing is left;
    /// otherwise the guard back, to wait with. `O(1)`.
    fn try_recv<'q>(&'q self, mut guard: MutexGuard<'q, Inner<T>>) -> Attempt<'q, T> {
        if let Some((item, bytes)) = guard.items.pop_front() {
            guard.held -= bytes;
            drop(guard);
            self.producer_cv.notify_one();
            return Attempt::Done(Some(item));
        }
        if guard.producer_closed || guard.cancelled {
            return Attempt::Done(None);
        }
        Attempt::Wait(guard)
    }

    fn lock(&self) -> MutexGuard<'_, Inner<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use super::BoundedQueue;

    #[test]
    fn bytes_bound_the_queue_and_a_heavy_item_passes_alone() {
        let queue = Arc::new(BoundedQueue::with_bytes(64, 100));
        let sent = Arc::new(AtomicUsize::new(0));
        let producer = {
            let (queue, sent) = (Arc::clone(&queue), Arc::clone(&sent));
            thread::spawn(move || {
                for (item, bytes) in [(1, 60), (2, 60), (3, 500)] {
                    queue.send_weighed(item, bytes).unwrap();
                    sent.fetch_add(1, Ordering::SeqCst);
                }
                queue.close_producer();
            })
        };
        while sent.load(Ordering::SeqCst) < 1 {
            thread::yield_now();
        }
        thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(
            sent.load(Ordering::SeqCst),
            1,
            "60 + 60 bytes waits for room"
        );
        assert_eq!(queue.recv_blocking(), Some(1));
        assert_eq!(queue.recv_blocking(), Some(2));
        assert_eq!(
            queue.recv_blocking(),
            Some(3),
            "500 bytes pass into an empty queue"
        );
        assert_eq!(queue.recv_blocking(), None);
        producer.join().unwrap();
    }
}
