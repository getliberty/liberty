//! The memory query results may hold from serialisation until their
//! response body is dropped.
//!
//! A result outlives its query slot: the slot is free once the result is
//! serialised, but its JSON stays alive until the client has taken the
//! whole body. So the serialised-output shares of all query slots form
//! one pool of bytes ([`ResultMemory`]): an evaluation reserves its whole
//! share before it takes its slot (one acquire, waited for until the
//! request deadline, like the slot; first, so no slot sits idle while
//! responses drain), carries it with the slot into the blocking work
//! (`routes::data::engine::slot`), so a request that goes away cannot free
//! memory the work still fills, keeps what its JSON needs once serialised
//! ([`ResultReservation::hold`]) and gives the rest back. The response's
//! bytes own what it kept ([`ResultLease`]) and free it when the last of
//! them is dropped: sent in full (out of hyper's send buffer too), or its
//! connection closed, by the client or by the connection rules that drop a
//! slow reader (`response_write_stall`, `min_response_rate`, and the
//! result's completion deadline, `min_result_rate`: `serve`). One client
//! address holds at most a quarter of the pool and one share ([`PeerMemory`]). One
//! atomic operation per query and one per response, never per value.
//!
//! A response whose size is known only once written (doc, GraphQL) is
//! charged its exact length before its slot goes
//! ([`ResultMemory::charge_written`]), or kept in bounded `staging`.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::RequestBudget;
use super::peer::{Peer, PeerLimit, PeerMemory, PeerPermit, PooledPermit};
use super::staging::{Charged, StagingMemory};
use crate::error::ApiError;

/// The bytes serialised query results may hold at once, shared by every
/// request (a field of [`RequestBudget`]).
#[derive(Debug, Clone)]
pub(crate) struct ResultMemory {
    pool: Arc<Semaphore>,
    /// One evaluation's share (`QueryLimits::memory.output`), in bytes.
    share: u32,
    /// What each client address may hold of `pool`.
    peers: PeerMemory,
    /// What written responses keep between their slot and `pool`.
    staging: StagingMemory,
}

impl ResultMemory {
    /// `slots` shares of `output` bytes (`QueryLimits::memory.output`).
    pub(crate) fn new(slots: std::num::NonZeroUsize, output: u64) -> Self {
        let share = permits(output);
        // Lossless: a `u32` fits a `usize` on every supported target.
        let bytes = slots
            .get()
            .saturating_mul(share as usize)
            .min(Semaphore::MAX_PERMITS);
        Self {
            pool: Arc::new(Semaphore::new(bytes)),
            share,
            peers: PeerMemory::new(PeerLimit::of(bytes, share)),
            staging: StagingMemory::new(0, share),
        }
    }

    /// This memory with one share of staging for each of `store_slots`.
    pub(crate) fn with_staging(self, store_slots: usize) -> Self {
        Self {
            staging: StagingMemory::new(store_slots, self.share),
            ..self
        }
    }

    /// Reserves one evaluation's share, of its client address's memory
    /// first, then of the pool, each waited for until the request deadline
    /// (then the same timeout as waiting for a query slot).
    pub(crate) async fn reserve(
        &self,
        budget: &RequestBudget,
    ) -> Result<ResultReservation, ApiError> {
        self.reserve_exact(budget, self.share).await
    }

    /// `json`, written under a store or query slot before its memory was
    /// reserved (its size is known only once written), charged before the
    /// slot goes and never waited for (`staging`): its exact length of
    /// `peer`'s part and the pool now, else of staging, else nothing. It
    /// was written within [`Self::share`]; a longer one is a bug (500).
    pub(crate) fn charge_written(
        &self,
        peer: Option<Peer>,
        json: String,
    ) -> Result<Charged, ApiError> {
        let bytes = u32::try_from(json.len())
            .ok()
            .filter(|bytes| *bytes <= self.share)
            .ok_or_else(|| {
                ApiError::internal(format!(
                    "a {}-byte response outgrew its {}-byte share",
                    json.len(),
                    self.share
                ))
            })?;
        Ok(match self.peers.try_charge(&self.pool, peer, bytes) {
            Some(held) => Charged::Held(HeldJson {
                json,
                memory: ResultLease::from(held),
            }),
            None => self.staging.stage(peer, bytes, json),
        })
    }

    /// One evaluation's share: the most bytes one result may hold.
    pub(crate) fn share(&self) -> u32 {
        self.share
    }

    /// Exactly `bytes`, waited for as [`Self::reserve`] (a written
    /// response's length, [`Charged::Retry`]).
    pub(crate) async fn reserve_exact(
        &self,
        budget: &RequestBudget,
        bytes: u32,
    ) -> Result<ResultReservation, ApiError> {
        let peer = match budget.peer {
            Some(peer) => Some(self.peers.reserve(budget, peer, bytes).await?),
            None => None,
        };
        let permit = budget
            .acquire(Arc::clone(&self.pool), bytes, "result memory")
            .await?;
        Ok(ResultReservation { permit, peer })
    }

    /// Bytes no result holds now.
    #[cfg(test)]
    pub(crate) fn available(&self) -> usize {
        self.pool.available_permits()
    }

    /// The staging of written responses.
    #[cfg(test)]
    pub(crate) fn staging(&self) -> &StagingMemory {
        &self.staging
    }

    /// Client addresses that hold result memory now.
    #[cfg(test)]
    pub(crate) fn peers(&self) -> usize {
        self.peers.addresses()
    }
}

/// The bytes one serialisation may write: `output`, at most `u32::MAX` (a
/// semaphore takes at most that many permits at once; an output share is
/// at most 128 MiB).
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to `u32::MAX` first"
)]
const fn permits(output: u64) -> u32 {
    if output > u32::MAX as u64 {
        u32::MAX
    } else {
        output as u32
    }
}

/// One evaluation's share of [`ResultMemory`], until its JSON exists.
#[derive(Debug)]
pub(crate) struct ResultReservation {
    permit: OwnedSemaphorePermit,
    /// The client address's part, when the request has one.
    peer: Option<PeerPermit>,
}

impl ResultReservation {
    /// The most bytes the JSON may take.
    pub(crate) fn bytes(&self) -> u64 {
        self.permit.num_permits() as u64
    }

    /// `json`, holding its own length of the reservation; the rest goes
    /// back to the pool. `json` was written under [`Self::bytes`], so it
    /// fits; a longer one is an engine bug (500).
    pub(crate) fn hold(self, json: String) -> Result<HeldJson, ApiError> {
        self.hold_with_extra(json, 0)
    }

    /// [`Self::hold`] when the response envelope carries `extra_bytes` of
    /// additional bounded payload (such as a serialized `resultSourceMap`)
    /// alongside `json`, charging `json.len() + extra_bytes` to both the pool
    /// and per-peer reservations until the whole body is dropped.
    pub(crate) fn hold_with_extra(
        mut self,
        json: String,
        extra_bytes: usize,
    ) -> Result<HeldJson, ApiError> {
        let total = json.len().saturating_add(extra_bytes);
        let reserved = self.bytes();
        let outgrew = || {
            ApiError::internal(format!(
                "a {total}-byte result outgrew its {reserved}-byte reservation",
            ))
        };
        let pool = self.permit.split(total).ok_or_else(outgrew)?;
        let peer = match self.peer.as_mut() {
            Some(peer) => Some(peer.split(total).ok_or_else(outgrew)?),
            None => None,
        };
        Ok(HeldJson {
            json,
            memory: ResultLease {
                _pool: pool,
                _peer: peer,
            },
        })
    }
}

/// The [`ResultMemory`] a serialised result holds, of the pool and of its
/// client address, until dropped.
#[derive(Debug)]
pub(crate) struct ResultLease {
    _pool: OwnedSemaphorePermit,
    _peer: Option<PeerPermit>,
}

impl From<PooledPermit> for ResultLease {
    fn from(held: PooledPermit) -> Self {
        Self {
            _pool: held.pool,
            _peer: held.peer,
        }
    }
}

/// A serialised result and the [`ResultMemory`] it holds until dropped.
#[derive(Debug)]
pub(crate) struct HeldJson {
    json: String,
    memory: ResultLease,
}

impl HeldJson {
    /// The JSON text.
    #[cfg(test)]
    pub(crate) fn as_str(&self) -> &str {
        &self.json
    }

    /// The JSON text and what holds its memory, to move into a body.
    pub(crate) fn into_parts(self) -> (String, ResultLease) {
        (self.json, self.memory)
    }
}
