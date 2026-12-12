//! [`CompletionDeadline`]: the response extension of a body that must be
//! sent whole by a deadline (a query result:
//! `HttpLimits::min_result_rate`, SEC-1), and [`Deadlines`], a
//! connection's watch over them.
//!
//! The deadline holds while any of the body's bytes are alive, not only
//! while the body is: hyper drops a body once it has taken its last frame,
//! but those bytes, and the result memory they hold, may still wait in
//! hyper's send buffer for a slow client. So the bytes hold an
//! [`Unsent`] token and the watch holds a weak reference to it; past the
//! deadline with the token alive the connection is dropped
//! ([`Stall::Deadline`](super::Stall)), which drops the bytes.

use std::sync::{Arc, Mutex, Weak};

use axum::response::Response;
use tokio::time::Instant;

use super::registry::lock;

/// Marks a response whose bytes must all be sent by `by`.
#[derive(Debug, Clone)]
pub(crate) struct CompletionDeadline {
    by: Instant,
    unsent: Weak<()>,
}

/// Held by a response's bytes until the last of them is dropped (sent, or
/// its connection gone).
#[derive(Debug)]
pub(crate) struct Unsent {
    _token: Arc<()>,
}

impl CompletionDeadline {
    /// A deadline `by` for the bytes that will hold the returned token.
    pub(crate) fn new(by: Instant) -> (Self, Unsent) {
        let unsent = Arc::new(());
        let deadline = Self {
            by,
            unsent: Arc::downgrade(&unsent),
        };
        (deadline, Unsent { _token: unsent })
    }

    /// `response`, marked with this deadline.
    pub(crate) fn mark(self, mut response: Response) -> Response {
        response.extensions_mut().insert(self);
        response
    }

    /// The deadline `response` is marked with, if any.
    pub(in crate::serve) fn of<B>(response: &http::Response<B>) -> Option<Self> {
        response.extensions().get::<Self>().cloned()
    }

    fn unsent(&self) -> bool {
        self.unsent.strong_count() > 0
    }
}

/// The completion deadlines of one connection's responses whose bytes are
/// still alive.
#[derive(Debug, Default)]
pub(super) struct Deadlines(Mutex<Vec<CompletionDeadline>>);

impl Deadlines {
    /// Watches `deadline` until its bytes are gone.
    pub(super) fn watch(&self, deadline: CompletionDeadline) {
        lock(&self.0).push(deadline);
    }

    /// Whether, at `now`, bytes are alive past their deadline; forgets
    /// those whose bytes are gone. `O(responses watched)`.
    pub(super) fn passed(&self, now: Instant) -> bool {
        let mut deadlines = lock(&self.0);
        deadlines.retain(CompletionDeadline::unsent);
        deadlines.iter().any(|deadline| now >= deadline.by)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_deadline_binds_while_its_bytes_are_alive() {
        let deadlines = Deadlines::default();
        let start = Instant::now();
        let (deadline, unsent) = CompletionDeadline::new(start + Duration::from_secs(1));
        deadlines.watch(deadline);
        assert!(!deadlines.passed(start));
        assert!(deadlines.passed(start + Duration::from_secs(1)));
        drop(unsent);
        assert!(!deadlines.passed(start + Duration::from_secs(2)));
        assert!(lock(&deadlines.0).is_empty(), "forgotten once sent");
    }
}
