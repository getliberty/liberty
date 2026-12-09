//! A credential lookup's reservation: what `CredentialCache::begin`
//! decides ([`Action`]), and the [`Load`] that owns a read until it
//! publishes its answer or is dropped. Human review: revocation and
//! concurrency.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use liberty_core::telemetry::CacheStats;
use tokio::sync::Notify;
use tokio::sync::futures::OwnedNotified;

use super::super::limiter::LookupPermit;
use super::{Accepted, Key, Stamped, State};
use crate::authenticator::AuthError;
use crate::sync::lock;

pub(super) enum Action<'a, V> {
    Hit(Accepted<V>),
    Wait(OwnedNotified),
    Load(Load<'a, V>),
}

/// A dropped lookup must release both its slot and every waiting request.
/// The identity of the notification distinguishes pre-revocation reads.
pub(super) struct Load<'a, V> {
    pub(super) state: &'a Mutex<State<V>>,
    /// Where an answer's publication counts the entries it expired.
    pub(super) stats: &'a CacheStats,
    pub(super) key: Key,
    pub(super) signal: Arc<Notify>,
    /// [`State::generation`] when the read began.
    pub(super) generation: u64,
    pub(super) _permit: LookupPermit<'a>,
}

impl<V> Load<'_, V> {
    fn current(&self, state: &State<V>) -> bool {
        state
            .pending
            .get(&self.key)
            .is_some_and(|signal| Arc::ptr_eq(signal, &self.signal))
    }

    pub(super) fn publish(
        self,
        answer: Option<Stamped<V>>,
        now: Instant,
    ) -> Result<Accepted<V>, AuthError>
    where
        V: Clone,
    {
        let mut state = lock(self.state);
        if !self.current(&state) {
            return Err(AuthError::Busy);
        }
        let value = answer.as_ref().map(|entry| entry.credential.accepted());
        if state.generation == self.generation {
            let expired = state.cache.put(self.key.clone(), answer, now);
            self.stats.evicted(expired);
        }
        value.ok_or(AuthError::SessionNotFound)
    }
}

impl<V> Drop for Load<'_, V> {
    fn drop(&mut self) {
        {
            let mut state = lock(self.state);
            if self.current(&state) {
                state.pending.remove(&self.key);
            }
        }
        self.signal.notify_waiters();
    }
}
