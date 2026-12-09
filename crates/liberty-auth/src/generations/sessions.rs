//! The sessions [`AccessGenerations`](super::AccessGenerations) follows for
//! cached session credentials: whether each still authenticates (not
//! revoked, its user neither disabled nor deleted), shared with every cache
//! entry read for it as one [`Liveness`], and the users whose listeners wait
//! for one of their sessions to end (decision 2026-12-17-session-revocation).
//! Human review: auth (revocation latency), concurrency.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use liberty_core::UserId;
use tokio::sync::watch;
use uuid::Uuid;

use crate::sync::{read, write};

/// The session a cached credential was read for: `sessions.session_id` and
/// its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionOf {
    pub(crate) id: Uuid,
    pub(crate) user: UserId,
}

/// One followed session's standing on this node, held by the tracker and
/// by every cache entry read for the session. O(1) to check: four
/// atomic loads.
#[derive(Debug)]
pub(crate) struct Liveness {
    /// Set when the session stopped authenticating, or when the node
    /// stopped following it: no entry holding it is served again.
    stale: AtomicBool,
    /// The first revalidation that must confirm the session before an
    /// entry holding it is served (0: none). Set when a read that began
    /// before a revalidation started joins it afterwards: that pass may
    /// have listed the followed sessions without it.
    needs: AtomicU64,
    /// The last revalidation that found the session still authenticating.
    confirmed: AtomicU64,
    /// The revalidation during which an entry holding it was last used.
    used: AtomicU64,
}

impl Liveness {
    fn new(sweep: u64) -> Self {
        Self {
            stale: AtomicBool::new(false),
            needs: AtomicU64::new(0),
            confirmed: AtomicU64::new(0),
            used: AtomicU64::new(sweep),
        }
    }

    /// The standing of a session the node cannot follow: never served.
    pub(super) fn unfollowed() -> Arc<Self> {
        let live = Self::new(0);
        live.stale.store(true, Ordering::Release);
        Arc::new(live)
    }

    /// Whether an entry holding it may be served, marking it used during
    /// `sweep`.
    pub(super) fn is_live(&self, sweep: u64) -> bool {
        if self.used.load(Ordering::Relaxed) != sweep {
            self.used.store(sweep, Ordering::Relaxed);
        }
        !self.stale.load(Ordering::Acquire)
            && self.confirmed.load(Ordering::Acquire) >= self.needs.load(Ordering::Acquire)
    }

    fn end(&self) {
        self.stale.store(true, Ordering::Release);
    }
}

/// One followed session.
struct Followed {
    user: UserId,
    live: Arc<Liveness>,
}

/// What [`Sessions::prune`] lists for one revalidation.
pub(super) type Listed = Vec<(Uuid, Arc<Liveness>, UserId)>;

/// The followed sessions, at most `capacity` of them unless their user has
/// a listener (listeners are bounded by their own limits).
pub(super) struct Sessions {
    map: RwLock<HashMap<Uuid, Followed>>,
    /// Users with open listeners: told when one of their sessions ends.
    listeners: RwLock<HashMap<UserId, watch::Sender<()>>>,
    capacity: usize,
}

impl Sessions {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            map: RwLock::new(HashMap::new()),
            listeners: RwLock::new(HashMap::new()),
            capacity,
        }
    }

    /// Follows `session`, read by a lookup that began during revalidation
    /// `read_sweep`: its [`Liveness`], shared with every entry read for it.
    /// Past the bound (and no listener of its user) the session is not
    /// followed and its entries are never served. `sweeps` is read under
    /// the table's lock, as for projects (`Projects::insert`).
    pub(super) fn follow(
        &self,
        session: &SessionOf,
        read_sweep: u64,
        sweeps: &AtomicU64,
    ) -> Arc<Liveness> {
        // Listeners before sessions, the order every holder of both takes.
        let listened = self.listened(&session.user);
        let mut followed = write(&self.map);
        let sweep = sweeps.load(Ordering::Acquire);
        let live = match followed.get(&session.id) {
            Some(entry) => Arc::clone(&entry.live),
            None if followed.len() >= self.capacity && !listened => {
                return Liveness::unfollowed();
            }
            None => {
                let live = Arc::new(Liveness::new(sweep));
                let entry = Followed {
                    user: session.user.clone(),
                    live: Arc::clone(&live),
                };
                followed.insert(session.id, entry);
                live
            }
        };
        if read_sweep != sweep {
            live.needs.fetch_max(sweep + 1, Ordering::AcqRel);
        }
        live
    }

    /// A subscription that is told when one of `user`'s followed sessions
    /// ends; while it is held, the user's sessions stay followed.
    pub(super) fn listen(&self, user: &UserId) -> watch::Receiver<()> {
        if let Some(sender) = read(&self.listeners).get(user) {
            return sender.subscribe();
        }
        write(&self.listeners)
            .entry(user.clone())
            .or_insert_with(|| watch::channel(()).0)
            .subscribe()
    }

    fn listened(&self, user: &UserId) -> bool {
        read(&self.listeners)
            .get(user)
            .is_some_and(|sender| sender.receiver_count() > 0)
    }

    /// Drops the sessions unused for more than `idle_sweeps` revalidations
    /// before `sweep` whose user has no listener (their entries are read
    /// again), and the listener channels nobody holds; lists the sessions
    /// still followed.
    pub(super) fn prune(&self, sweep: u64, idle_sweeps: u128) -> Listed {
        write(&self.listeners).retain(|_, sender| sender.receiver_count() > 0);
        let listeners = read(&self.listeners);
        let mut followed = write(&self.map);
        followed.retain(|_, entry| {
            let idle = u128::from(sweep.saturating_sub(entry.live.used.load(Ordering::Acquire)));
            let keep = idle <= idle_sweeps || listeners.contains_key(&entry.user);
            if !keep {
                entry.live.end();
            }
            keep
        });
        followed
            .iter()
            .map(|(id, entry)| (*id, Arc::clone(&entry.live), entry.user.clone()))
            .collect()
    }

    /// Records what revalidation `sweep` found for `listed`: a session in
    /// `live` is confirmed; any other stopped authenticating, so it is
    /// dropped, its entries are never served again and its user's
    /// listeners are told. Answers how many ended.
    pub(super) fn apply(&self, listed: Listed, live: &HashSet<Uuid>, sweep: u64) -> usize {
        let mut ended = Vec::new();
        for (id, liveness, user) in listed {
            if live.contains(&id) {
                liveness.confirmed.fetch_max(sweep, Ordering::AcqRel);
            } else {
                liveness.end();
                ended.push((id, user));
            }
        }
        if !ended.is_empty() {
            let listeners = read(&self.listeners);
            let mut followed = write(&self.map);
            for (id, user) in &ended {
                followed.remove(id);
                if let Some(sender) = listeners.get(user) {
                    sender.send_replace(());
                }
            }
        }
        ended.len()
    }

    /// How many sessions are followed.
    pub(super) fn len(&self) -> usize {
        read(&self.map).len()
    }
}
