//! The projects [`AccessGenerations`](super::AccessGenerations) follows:
//! each one's last known access generation, when a credential of it was
//! last used, and its listeners' subscriptions (the module header of
//! `generations` states the rules).
//! Human review: auth (revocation latency), concurrency.

use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use liberty_core::ProjectId;
use liberty_store::AccessGeneration;
use tokio::sync::watch;

use crate::sync::{read, write};

/// The followed projects, at most `capacity` of them for cached credentials
/// (listeners are bounded by their own limits).
pub(super) struct Projects {
    map: RwLock<HashMap<ProjectId, Followed>>,
    capacity: usize,
}

/// One followed project.
struct Followed {
    generation: watch::Sender<AccessGeneration>,
    /// The revalidation during which a credential of it was last used.
    used: AtomicU64,
    /// The first revalidation that must confirm the generation before a
    /// credential stamped with it is current (0: none). Set when a value
    /// read before a revalidation started is followed afterwards: that pass
    /// may have listed the followed projects without it.
    needs: AtomicU64,
    /// The last revalidation that read the project's generation.
    confirmed: AtomicU64,
}

/// What [`Projects::stamp`] knows about a project.
pub(super) enum Known {
    /// Followed at this generation.
    At(AccessGeneration),
    /// Not followed, and the bound is reached: never current.
    Full,
    /// Not followed yet: read it.
    Unknown,
}

impl Projects {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            map: RwLock::new(HashMap::new()),
            capacity,
        }
    }

    /// How many projects are followed.
    pub(super) fn len(&self) -> usize {
        read(&self.map).len()
    }

    /// Drops the projects unused for more than `idle_sweeps` revalidations
    /// before `sweep` and without listeners; answers the projects still
    /// followed and how many were dropped.
    pub(super) fn prune(&self, sweep: u64, idle_sweeps: u128) -> (Vec<ProjectId>, usize) {
        let mut followed = write(&self.map);
        let before = followed.len();
        followed.retain(|_, entry| {
            entry.generation.receiver_count() > 0
                || u128::from(sweep.saturating_sub(entry.used.load(Ordering::Acquire)))
                    <= idle_sweeps
        });
        let dropped = before - followed.len();
        (followed.keys().cloned().collect(), dropped)
    }

    /// Records the generations revalidation `sweep` read for `listed`
    /// (`stored`), telling the listeners of moved projects; a listed
    /// project missing from `stored` was deleted and is dropped (its
    /// listeners told). Answers how many moved and how many were dropped.
    pub(super) fn apply(
        &self,
        listed: Vec<ProjectId>,
        stored: &HashMap<ProjectId, AccessGeneration>,
        sweep: u64,
    ) -> (usize, usize) {
        let mut moved = 0;
        let mut gone = Vec::new();
        {
            let followed = read(&self.map);
            for project in listed {
                match (stored.get(&project), followed.get(&project)) {
                    (Some(&generation), Some(entry)) => {
                        if entry.raise(generation) {
                            moved += 1;
                        }
                        entry.confirmed.fetch_max(sweep, Ordering::AcqRel);
                    }
                    (None, Some(_)) => gone.push(project),
                    (_, None) => {}
                }
            }
        }
        if !gone.is_empty() {
            let mut followed = write(&self.map);
            for project in &gone {
                followed.remove(project);
            }
        }
        (moved, gone.len())
    }

    /// Tells every followed project's listeners to check their access
    /// again, whether or not its generation moved.
    pub(super) fn tell_all(&self) {
        for entry in read(&self.map).values() {
            entry.generation.send_modify(|_| {});
        }
    }

    /// A subscription to `project`'s generation, if followed.
    pub(super) fn subscribe(
        &self,
        project: &ProjectId,
    ) -> Option<watch::Receiver<AccessGeneration>> {
        read(&self.map)
            .get(project)
            .map(|entry| entry.generation.subscribe())
    }

    /// What this node knows of `project`, marking it used during `sweep`.
    pub(super) fn stamp(&self, project: &ProjectId, sweep: u64) -> Known {
        let followed = read(&self.map);
        if let Some(entry) = followed.get(project) {
            entry.touch(sweep);
            return Known::At(*entry.generation.borrow());
        }
        if followed.len() >= self.capacity {
            Known::Full
        } else {
            Known::Unknown
        }
    }

    /// Whether a credential of `project` stamped `stamp` is not older than
    /// the followed generation, and that generation is confirmed, marking
    /// it used during `sweep`. O(1): a read lock and one hash lookup.
    pub(super) fn is_current(
        &self,
        project: &ProjectId,
        stamp: AccessGeneration,
        sweep: u64,
    ) -> bool {
        read(&self.map).get(project).is_some_and(|entry| {
            entry.touch(sweep);
            stamp >= *entry.generation.borrow()
                && entry.confirmed.load(Ordering::Acquire) >= entry.needs.load(Ordering::Acquire)
        })
    }

    /// Follows `project` at `generation`, read by a lookup that began
    /// during revalidation `read_sweep` (keeping a newer one followed
    /// meanwhile), used now: the generation followed and a subscription to
    /// it. `sweeps` is read under the table's lock, which every
    /// revalidation takes to list the followed projects after it counts
    /// itself: a pass that started since the read began and may have
    /// listed the table without `project` is seen here.
    pub(super) fn insert(
        &self,
        project: &ProjectId,
        generation: AccessGeneration,
        read_sweep: u64,
        sweeps: &AtomicU64,
    ) -> (AccessGeneration, watch::Receiver<AccessGeneration>) {
        let mut followed = write(&self.map);
        let sweep = sweeps.load(Ordering::Acquire);
        let entry = followed.entry(project.clone()).or_insert_with(|| Followed {
            generation: watch::channel(generation).0,
            used: AtomicU64::new(sweep),
            needs: AtomicU64::new(0),
            confirmed: AtomicU64::new(0),
        });
        entry.raise(generation);
        entry.touch(sweep);
        if read_sweep != sweep {
            entry.needs.fetch_max(sweep + 1, Ordering::AcqRel);
        }
        (*entry.generation.borrow(), entry.generation.subscribe())
    }
}

impl Followed {
    /// Records `generation` if newer, telling listeners; whether it moved.
    fn raise(&self, generation: AccessGeneration) -> bool {
        self.generation.send_if_modified(|known| {
            let newer = generation > *known;
            if newer {
                *known = generation;
            }
            newer
        })
    }

    /// Marks the project used during `sweep` (one atomic store, skipped
    /// when already marked, so concurrent hits do not contend).
    fn touch(&self, sweep: u64) {
        if self.used.load(Ordering::Relaxed) != sweep {
            self.used.store(sweep, Ordering::Relaxed);
        }
    }
}
