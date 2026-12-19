//! Follows every transaction from its scheduled start to its event on
//! another node: ack latency, G5 (scheduled start → own event at a remote
//! listener), G4 (ack → remote event), commit → stamp, outcome counts and
//! round trips. One mutex, held for a few hash-map operations per event.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

use super::histo::{Latency, Schedule, minute_bucket};
use super::trips::RoundTrips;
use crate::check::Answers;
use crate::path::CommitOutcome;

/// An API node of the in-process cluster.
pub(crate) type NodeId = usize;

#[derive(Debug)]
struct Track {
    ds: i32,
    scheduled: Instant,
    origin: NodeId,
    minute: Option<usize>,
    ack: Option<Instant>,
    seen: Option<(Instant, i64)>,
}

#[derive(Debug)]
struct State {
    tracks: HashMap<String, Track>,
    ack: Latency,
    g5: Latency,
    g4: Latency,
    stamp: Latency,
    cycle: Latency,
    cycle_minutes: Vec<Latency>,
    batch: Latency,
    /// G5 per minute of the measured window (G5c: drift).
    g5_minutes: Vec<Latency>,
    /// Ack per minute of the measured window (G7: admitted latency bounded).
    ack_minutes: Vec<Latency>,
    /// Per dataset: highest seq stamped by a sequencer call → when it returned.
    stamps: HashMap<i32, BTreeMap<i64, Instant>>,
    outcomes: BTreeMap<&'static str, u64>,
    errors: BTreeMap<String, u64>,
    batch_errors: BTreeMap<String, u64>,
    answers: Answers,
}

/// The shared tracker of one load run.
#[derive(Debug)]
pub(crate) struct Probe {
    state: Mutex<State>,
    schedule: OnceLock<Schedule>,
    remote_only: bool,
    /// Round trips by kind.
    pub(crate) trips: RoundTrips,
}

/// What a run measured, taken from the probe at its end.
#[derive(Debug)]
pub(crate) struct ProbeReport {
    pub(crate) ack: Latency,
    pub(crate) g5: Latency,
    pub(crate) g4: Latency,
    pub(crate) stamp: Latency,
    pub(crate) cycle: Latency,
    pub(crate) cycle_minutes: Vec<Latency>,
    pub(crate) batch: Latency,
    pub(crate) g5_minutes: Vec<Latency>,
    pub(crate) ack_minutes: Vec<Latency>,
    pub(crate) outcomes: BTreeMap<&'static str, u64>,
    pub(crate) errors: BTreeMap<String, u64>,
    /// A: batch errors that led to a bisect (their requests were retried).
    pub(crate) batch_errors: BTreeMap<String, u64>,
    /// What the clients were told (for the parity check).
    pub(crate) answers: Answers,
    /// Committed and measured, but never seen on another node.
    pub(crate) unobserved: u64,
}

impl Probe {
    /// With one node, "another node" is the same node.
    pub(crate) fn new(nodes: usize) -> Result<Self> {
        Ok(Self {
            state: Mutex::new(State {
                tracks: HashMap::new(),
                ack: Latency::new()?,
                g5: Latency::new()?,
                g4: Latency::new()?,
                stamp: Latency::new()?,
                cycle: Latency::new()?,
                cycle_minutes: Vec::new(),
                batch: Latency::new()?,
                g5_minutes: Vec::new(),
                ack_minutes: Vec::new(),
                stamps: HashMap::new(),
                outcomes: BTreeMap::new(),
                errors: BTreeMap::new(),
                batch_errors: BTreeMap::new(),
                answers: Answers::default(),
            }),
            schedule: OnceLock::new(),
            remote_only: nodes > 1,
            trips: RoundTrips::default(),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|poisoned| anyhow!("probe poisoned: {poisoned}"))
    }

    /// The cluster starts before the load, so arm the probe only once setup is complete.
    pub(crate) fn begin(&self, schedule: Schedule) -> Result<()> {
        self.schedule
            .set(schedule)
            .map_err(|second| anyhow!("probe already started, rejected second schedule {second:?}"))
    }

    /// A transaction is about to be sent by `origin`.
    pub(crate) fn start(
        &self,
        txn: &str,
        ds: i32,
        origin: NodeId,
        scheduled: Instant,
    ) -> Result<()> {
        let schedule = self
            .schedule
            .get()
            .ok_or_else(|| anyhow!("probe not started"))?;
        let minute = schedule.minute(scheduled)?;
        self.lock()?.tracks.insert(
            txn.to_owned(),
            Track {
                ds,
                scheduled,
                origin,
                minute,
                ack: None,
                seen: None,
            },
        );
        Ok(())
    }

    /// The client got `outcome` for `txn` at `at`.
    pub(crate) fn acked(&self, txn: &str, outcome: &CommitOutcome, at: Instant) -> Result<()> {
        let mut state = self.lock()?;
        let Some(track) = state.tracks.get_mut(txn) else {
            return Err(anyhow!("ack for untracked transaction {txn}"));
        };
        let minute = track.minute;
        let latency = at.saturating_duration_since(track.scheduled);
        track.ack = Some(at);
        match outcome {
            CommitOutcome::Committed { .. } | CommitOutcome::AlreadyExists => {
                state.answers.committed.push(txn.to_owned());
            }
            CommitOutcome::RevisionMismatch => state.answers.mismatched.push(txn.to_owned()),
            CommitOutcome::Conflict | CommitOutcome::Shed => {}
        }
        if let Some(minute) = minute {
            *state.outcomes.entry(outcome.label()).or_default() += 1;
            if matches!(outcome, CommitOutcome::Committed { .. }) {
                state.ack.record(latency);
                minute_bucket(&mut state.ack_minutes, minute)?.record(latency);
            }
        }
        if matches!(outcome, CommitOutcome::Committed { .. }) {
            finish(&mut state, txn)?;
        } else {
            state.tracks.remove(txn);
        }
        Ok(())
    }

    /// A request failed with an error no write path maps: counted by
    /// message, warm-up included, and reported with the run.
    pub(crate) fn failed(&self, txn: &str, error: &anyhow::Error) -> Result<()> {
        let mut state = self.lock()?;
        state.tracks.remove(txn);
        *state.errors.entry(format!("{error:#}")).or_default() += 1;
        Ok(())
    }

    /// A single-writer batch failed and is being bisected.
    pub(crate) fn batch_failed(&self, error: &sqlx::Error) -> Result<()> {
        *self
            .lock()?
            .batch_errors
            .entry(error.to_string())
            .or_default() += 1;
        Ok(())
    }

    /// A sequencer call stamped dataset `ds` up to `hi`, returning at `at`,
    /// after `cycle` with `stamped` rows.
    pub(crate) fn stamped(
        &self,
        ds: i32,
        hi: i64,
        stamped: u64,
        cycle: Duration,
        at: Instant,
    ) -> Result<()> {
        let mut state = self.lock()?;
        if stamped > 0 {
            state.stamps.entry(ds).or_default().entry(hi).or_insert(at);
        }
        if let Some(schedule) = self.schedule.get()
            && let Some(minute) = schedule.minute(at)?
        {
            if stamped > 0 {
                state.batch.record_count(stamped);
            }
            state.cycle.record(cycle);
            minute_bucket(&mut state.cycle_minutes, minute)?.record(cycle);
        }
        Ok(())
    }

    /// Node `node`'s tailer delivered `txn` (seq `seq`) at `at`.
    pub(crate) fn observed(&self, txn: &str, seq: i64, node: NodeId, at: Instant) -> Result<()> {
        let mut state = self.lock()?;
        let remote_only = self.remote_only;
        if let Some(track) = state.tracks.get_mut(txn)
            && track.seen.is_none()
            && (!remote_only || track.origin != node)
        {
            track.seen = Some((at, seq));
            finish(&mut state, txn)?;
        }
        Ok(())
    }

    /// The measurements; tracks still open count as unobserved.
    pub(crate) fn report(&self) -> Result<ProbeReport> {
        let state = self.lock()?;
        let unobserved = state
            .tracks
            .values()
            .filter(|t| t.minute.is_some() && t.ack.is_some() && t.seen.is_none())
            .count();
        Ok(ProbeReport {
            ack: state.ack.clone(),
            g5: state.g5.clone(),
            g4: state.g4.clone(),
            stamp: state.stamp.clone(),
            cycle: state.cycle.clone(),
            cycle_minutes: state.cycle_minutes.clone(),
            batch: state.batch.clone(),
            g5_minutes: state.g5_minutes.clone(),
            ack_minutes: state.ack_minutes.clone(),
            outcomes: state.outcomes.clone(),
            errors: state.errors.clone(),
            batch_errors: state.batch_errors.clone(),
            answers: state.answers.clone(),
            unobserved: u64::try_from(unobserved)?,
        })
    }
}

/// Records G5, G4 and commit→stamp once a track has both its ack and its
/// remote event, then forgets it.
fn finish(state: &mut State, txn: &str) -> Result<()> {
    let Some(track) = state.tracks.get(txn) else {
        return Ok(());
    };
    let (Some(ack), Some((seen, seq))) = (track.ack, track.seen) else {
        return Ok(());
    };
    if let Some(minute) = track.minute {
        let (ds, scheduled) = (track.ds, track.scheduled);
        let g5 = seen.saturating_duration_since(scheduled);
        state.g5.record(g5);
        minute_bucket(&mut state.g5_minutes, minute)?.record(g5);
        state.g4.record(seen.saturating_duration_since(ack));
        let stamp_at = state
            .stamps
            .get(&ds)
            .and_then(|by_hi| by_hi.range(seq..).next().map(|(_, at)| *at));
        if let Some(at) = stamp_at {
            state.stamp.record(at.saturating_duration_since(ack));
        }
    }
    state.tracks.remove(txn);
    Ok(())
}
