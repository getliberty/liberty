//! Single-flight cache for data-plane credentials. One lookup per digest
//! and target project, with separate bounds for reads and waiting callers.
//! A notification carries no identity. Every caller rechecks its own key,
//! TTL and wall-clock expiry, and, with [`AccessGenerations`], that the
//! project's access generation has not moved past the entry's stamp (taken
//! before the read) and that the session it was read for still
//! authenticates: a stale entry is read again, never served.
//! An answer from the cache (a credential or a cached refusal) counts a
//! hit, a lookup that reads counts a miss, and entries dropped at their
//! time to live count evictions ([`CacheStats`]).
//! Human review: revocation and concurrency.
//!
//! `reservation`: what a lookup begins with ([`Action`]) and the [`Load`]
//! that owns its read until it publishes or is dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_core::telemetry::{CacheStats, CacheTally};
use liberty_core::{AuthLimits, Clock, ProjectId, Timestamp};
use liberty_store::{AccessGeneration, SystemClock};
use tokio::sync::Notify;

use super::digest::{Cached, DigestCache};
use super::limiter::LookupLimiter;
use crate::authenticator::AuthError;
use crate::generations::{AccessGenerations, Liveness, SessionOf};
use crate::secret::SecretDigest;
use crate::sync::lock;

mod reservation;

use reservation::{Action, Load};

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    digest: SecretDigest,
    project: Option<ProjectId>,
}

#[derive(Clone)]
pub(crate) struct Credential<V> {
    pub(crate) value: V,
    pub(crate) expires_at: Option<Timestamp>,
    /// The session it was read for (`None`: a robot token).
    pub(crate) session: Option<SessionOf>,
}

impl<V> Credential<V> {
    fn valid(&self, now: Timestamp) -> bool {
        self.expires_at.is_none_or(|end| now < end)
    }

    /// What a lookup answers for it: the value and when it stops.
    fn accepted(&self) -> Accepted<V>
    where
        V: Clone,
    {
        Accepted {
            value: self.value.clone(),
            expires_at: self.expires_at,
        }
    }
}

/// A credential a lookup accepted: its value and when it stops proving it
/// (`None`: never).
pub(crate) struct Accepted<V> {
    pub(crate) value: V,
    pub(crate) expires_at: Option<Timestamp>,
}

/// A cached credential, the access generation of its project when it was
/// read (`None`: none followed, so never current for a project) and the
/// standing of its session (`None`: no session, or no generations).
struct Stamped<V> {
    credential: Credential<V>,
    stamp: Option<AccessGeneration>,
    live: Option<Arc<Liveness>>,
}

struct State<V> {
    cache: DigestCache<Stamped<V>, Key>,
    pending: HashMap<Key, Arc<Notify>>,
    /// Moves on every [`CredentialCache::forget_where`]: a read that began
    /// before it answers its own caller but caches nothing.
    generation: u64,
}

pub(crate) struct CredentialCache<V> {
    state: Mutex<State<V>>,
    reads: LookupLimiter,
    waiters: LookupLimiter,
    stats: CacheStats,
    pub(crate) clock: Box<dyn Fn() -> Instant + Send + Sync>,
    /// The wall clock `expires_at` is compared with.
    pub(crate) wall: Box<dyn Clock>,
    /// The node's access generations; `None`: entries live for their time
    /// to live only.
    pub(crate) generations: Option<AccessGenerations>,
}

impl<V: Clone> CredentialCache<V> {
    pub(crate) fn new(limits: &AuthLimits) -> Self {
        Self {
            state: Mutex::new(State {
                cache: DigestCache::from_limits(limits),
                pending: HashMap::new(),
                generation: 0,
            }),
            reads: LookupLimiter::new(limits.token_lookups),
            waiters: LookupLimiter::new(limits.credential_waiters),
            stats: CacheStats::new(),
            clock: Box::new(Instant::now),
            wall: Box::new(SystemClock),
            generations: None,
        }
    }

    /// Detach old reads from every project, including the global host.
    /// Their reservations can no longer publish or remove a replacement.
    pub(crate) fn invalidate(&self, sha256: &[u8; 32]) {
        let digest = SecretDigest::from_bytes(*sha256);
        let mut state = lock(&self.state);
        state.cache.invalidate_where(|key| key.digest == digest);
        state.pending.retain(|key, _| key.digest != digest);
    }

    /// Drops every cached answer whose value satisfies `matches` (a revoked
    /// robot, whatever its digest). A read in flight began before the
    /// revocation committed: it still answers its own caller, which raced
    /// the revocation, but cannot cache what it read.
    pub(crate) fn forget_where(&self, matches: impl Fn(&V) -> bool) {
        let mut state = lock(&self.state);
        state
            .cache
            .invalidate_found_where(|entry| matches(&entry.credential.value));
        state.generation = state.generation.wrapping_add(1);
    }

    /// At most one wait per caller. If the read failed, was cancelled or
    /// wasn't cacheable, one caller can take over. Others get a retryable
    /// refusal instead of queuing serial database attempts. The loader
    /// borrows the reserved digest, so a hit never needs a second copy
    /// captured by the source callback.
    pub(crate) async fn lookup(
        &self,
        digest: SecretDigest,
        project: Option<&ProjectId>,
        load: impl AsyncFnOnce(&SecretDigest, Timestamp) -> Result<Option<Credential<V>>, AuthError>,
    ) -> Result<Accepted<V>, AuthError> {
        let key = Key {
            digest,
            project: project.cloned(),
        };
        let mut now = self.wall.timestamp()?;
        let mut action = self.begin(&key, now)?;
        if let Action::Wait(signal) = action {
            let _waiting = self.waiters.try_acquire()?;
            signal.await;
            now = self.wall.timestamp()?;
            action = self.begin(&key, now)?;
        }
        match action {
            Action::Hit(value) => Ok(value),
            Action::Wait(_) => Err(AuthError::Busy),
            Action::Load(owner) => {
                let read_sweep = self.generations.as_ref().map(AccessGenerations::sweep);
                let stamp = match (&self.generations, &key.project) {
                    (Some(generations), Some(project)) => generations
                        .stamp(project)
                        .await
                        .map_err(AuthError::Lookup)?,
                    _ => None,
                };
                let found = load(&key.digest, now).await?;
                let end = self.wall.timestamp()?;
                let found = found.filter(|entry| entry.valid(end));
                let stamped = found.map(|credential| {
                    let live = self.follow(&credential, read_sweep);
                    Stamped {
                        credential,
                        stamp,
                        live,
                    }
                });
                owner.publish(stamped, (self.clock)())
            }
        }
    }

    /// Cache probe and registration are atomic. Creating the notified
    /// future under this lock also covers completion before its first poll.
    fn begin(&self, key: &Key, now: Timestamp) -> Result<Action<'_, V>, AuthError> {
        let mono = (self.clock)();
        let mut state = lock(&self.state);
        match state.cache.get(key, mono) {
            Some(Cached::Found(entry)) if !entry.credential.valid(now) => {
                state.cache.invalidate(key);
                self.stats.hit();
                return Err(AuthError::SessionNotFound);
            }
            Some(Cached::Found(entry)) if self.current(key, entry) => {
                self.stats.hit();
                return Ok(Action::Hit(entry.credential.accepted()));
            }
            // Read before the project's access generation moved, or its
            // session ended: read again.
            Some(Cached::Found(_)) => state.cache.invalidate(key),
            Some(Cached::Missing) => {
                self.stats.hit();
                return Err(AuthError::SessionNotFound);
            }
            None => {}
        }
        if let Some(signal) = state.pending.get(key) {
            return Ok(Action::Wait(signal.clone().notified_owned()));
        }
        let permit = self.reads.try_acquire()?;
        let signal = Arc::new(Notify::new());
        state.pending.insert(key.clone(), Arc::clone(&signal));
        self.stats.miss();
        Ok(Action::Load(Load {
            state: &self.state,
            stats: &self.stats,
            key: key.clone(),
            signal,
            generation: state.generation,
            _permit: permit,
        }))
    }
}

impl<V> CredentialCache<V> {
    /// How long a credential that stops at `expires_at` (`None`: never)
    /// still proves its value, by the wall clock its validity is judged
    /// by: zero once it has expired.
    pub(crate) fn time_left(
        &self,
        expires_at: Option<Timestamp>,
    ) -> Result<Option<Duration>, AuthError> {
        let Some(end) = expires_at else {
            return Ok(None);
        };
        let now = self.wall.timestamp()?;
        let left = end.micros().saturating_sub(now.micros()).max(0);
        Ok(Some(Duration::from_micros(left.unsigned_abs())))
    }

    /// Its lookups and evictions so far (`liberty.cache.*`).
    pub(crate) fn stats(&self) -> CacheTally {
        self.stats.tally()
    }

    /// Whether `entry`, cached for `key`, may be served: always without
    /// generations. With them, its project's generation has not moved past
    /// its stamp (no project: the global host proves no role) and its
    /// session, if any, still authenticates, on every host.
    fn current(&self, key: &Key, entry: &Stamped<V>) -> bool {
        let Some(generations) = &self.generations else {
            return true;
        };
        let project = key
            .project
            .as_ref()
            .is_none_or(|project| generations.is_current(project, entry.stamp));
        project
            && entry
                .live
                .as_ref()
                .is_none_or(|live| generations.is_live(live))
    }

    /// The standing of the session `credential` was read for, by a lookup
    /// that began during `read_sweep`: followed from now on.
    fn follow(&self, credential: &Credential<V>, read_sweep: Option<u64>) -> Option<Arc<Liveness>> {
        let (Some(generations), Some(session), Some(read_sweep)) =
            (&self.generations, &credential.session, read_sweep)
        else {
            return None;
        };
        Some(generations.follow_session(session, read_sweep))
    }
}
