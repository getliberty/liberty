//! `NodeKind::Indexed`: `*[predicate]` evaluated once per element of an
//! enclosing traversal, as a hash join once that pays.
//!
//! - **First evaluation.** Scans the source as the filter would, testing
//!   each document (`document`), and records the domain: the documents
//!   for which no domain conjunct is `false`, in source order.
//! - **Later evaluations** test only the domain. With a term and a large
//!   enough domain, one of them records the term's index as it tests
//!   (`record`); after that, each evaluation looks its keys up (`probe`)
//!   and tests only the candidates: `O(k + c log c)` for `k` keys and `c`
//!   candidates instead of `O(N)` for `N` documents. A whole join of `M`
//!   outer elements is `O(N + D + E + Σ(k + c log c))` where the nested
//!   loop is `O(N·M)`.
//! - **Room.** A domain or a term index is recorded only when its room in
//!   the index allowance is free (`Join::room`), and given up only when
//!   that room can never come back (`slot::Attempt`). Room held by the key
//!   sets of enclosing filter evaluations comes back when they end, so a
//!   later evaluation tries again (a domain not recorded is scanned, as
//!   the filter would). Domains and indexes are held to the end of the
//!   evaluation: where two filters compete for the same room, the first to
//!   build still wins. A recording that runs out of the allowance leaves a
//!   lower bound on the room a whole one needs. The bound never decreases;
//!   an evaluation makes at most one attempt (an index's paid from the
//!   slot's credit like any recording, `join`, "Cost"; a domain's costs
//!   no steps); and a build is declared out of reach (`Room::Never`) only
//!   when the bound exceeds the whole allowance.
//!
//! **Results** are the scan's: candidates are tested in source order with
//! every conjunct, and a document is skipped only where a domain
//! conjunct or the term is `false` for it, which `&&` decides before
//! evaluating anything after it (`lower::hoist::probe`). Cost: `join`.

use std::sync::Arc;

use super::document::{self, Recorder, Tested, scan_steps};
use super::index::{Built, KeyIndex};
use super::keys::Keys;
use super::probe::{self, Candidates};
use super::record::Recording;
use super::slot::Slot;
use super::state::{Domain, DomainRecording, Skips};
use crate::Error;
use crate::eval::scope::{Frame, Scope};
use crate::eval::{Evaluator, Sink};
use crate::ir::{Probe, Term};
use crate::source::{DocumentSource, ScanRequest};
use crate::value::Value;

/// The smallest domain worth a term index. Measured (release, `*[_type
/// == 'o']{'x': *[_type == 'i' && _id == ^.ref]._id}`, 2 to 100 outer
/// documents): with 2 outer documents and up to 4 inner ones, building
/// the index cost up to 25% more than testing the domain; from 8 on it
/// cost the same or less, and with 4 or more outer documents it always
/// won. Below this, each evaluation tests the whole domain.
const INDEX_FROM: usize = 8;

/// Streams `*[predicate]` to `sink` (`slot`'s evaluation); always an array.
pub(crate) fn each<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    slot: usize,
    probe: &Probe,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
) -> Result<bool, Error> {
    let frame = ev.join().next_frame();
    // The step `*` takes.
    ev.tick()?;
    let mut state = ev.join().scans.take(slot);
    let run = Run {
        probe,
        scope,
        frame,
    };
    let result = run.evaluate(ev, &mut state, sink);
    ev.join().scans.put(slot, state);
    result.map(|()| true)
}

/// One evaluation of an indexed filter.
struct Run<'r, 'c> {
    probe: &'r Probe,
    scope: &'r Scope<'c>,
    frame: Frame,
}

impl Run<'_, '_> {
    fn evaluate<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        state: &mut Slot,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<(), Error> {
        let Built::Ready(domain) = &state.domain.built else {
            if state.records_domain(ev.join()) {
                return self.first(ev, state, sink);
            }
            return self.source(ev, &mut state.credit, None, sink).map(drop);
        };
        let domain = Arc::clone(domain);
        if let Some(term) = self.probe.term
            && domain.documents.len() >= INDEX_FROM
        {
            if let Built::Ready(index) = &state.index.built {
                let index = Arc::clone(index);
                return self.lookup(ev, state, (term, &index), &domain, sink);
            }
            if state.records_index(ev.join(), domain.documents.len()) {
                return self.record(ev, state, term, &domain, sink);
            }
        }
        let credit = &mut state.credit;
        Keys::lazy(self.probe.term)
            .within(ev, |ev, keys| {
                self.domain(ev, &domain, (None, keys), None, credit, sink)
            })
            .map(drop)
    }

    /// The first evaluation: the source scanned, its domain recorded.
    fn first<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        state: &mut Slot,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<(), Error> {
        let mut recording = DomainRecording::new();
        let complete = self.source(ev, &mut state.credit, Some(&mut recording), sink);
        state.recorded_domain(recording.finish(ev, matches!(complete, Ok(true))));
        complete.map(drop)
    }

    /// Tests every document of the source, recording the domain in
    /// `record`; `Ok(false)` when the sink stopped it.
    fn source<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        credit: &mut u64,
        mut record: Option<&mut DomainRecording>,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<bool, Error> {
        let scan = ev.source().scan(&ScanRequest::everything())?;
        Keys::lazy(self.probe.term).within(ev, |ev, keys| {
            for (source, document) in scan.docs.enumerate() {
                let document = document?;
                let (tested, stop) = self.test(ev, &document, (keys, None), credit, sink)?;
                if let Some(record) = record.as_deref_mut() {
                    record.next(ev, source, tested.in_domain.then_some(document));
                }
                if stop {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    /// Looks the term's keys up in `index` and tests the candidates, or
    /// the whole domain when the credit cannot pay for the lookups.
    fn lookup<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        state: &mut Slot,
        (term, index): (Term, &KeyIndex),
        domain: &Domain,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<(), Error> {
        let frame = self.scope.framed(&Value::Null, self.frame);
        let keys = Keys::lookup(ev, self.probe, &frame)?;
        let hasher = ev.join().scans.hasher.clone();
        // Taken after the last `?`: an error never drops the buffers.
        let mut scratch = std::mem::take(&mut ev.join().scans.scratch);
        let credit = &mut state.credit;
        let result = keys.within(ev, |ev, keys| {
            // Keys that are not held are not looked up: the domain is tested.
            let candidates = match keys.held() {
                Some(values) => {
                    probe::candidates(ev, (&hasher, term, index), values, credit, &mut scratch)?
                }
                None => None,
            };
            let positions = match candidates {
                None => None,
                Some(Candidates::Run(run)) => Some(run),
                Some(Candidates::Merged) => Some(&scratch.merged[..]),
            };
            self.domain(ev, domain, (positions, keys), None, credit, sink)
        });
        ev.join().scans.scratch = scratch;
        result.map(drop)
    }

    /// Tests the whole domain, recording the term's index as it goes.
    fn record<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        state: &mut Slot,
        term: Term,
        domain: &Domain,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<(), Error> {
        let hasher = ev.join().scans.hasher.clone();
        let mut recording = Recording::new(term, hasher, std::mem::take(&mut state.credit));
        let credit = &mut state.credit;
        let pass = Keys::lazy(self.probe.term).within(ev, |ev, keys| {
            self.domain(ev, domain, (None, keys), Some(&mut recording), credit, sink)
        });
        let complete = matches!(pass, Ok(true));
        let (credit, built) = recording.finish(ev, domain.documents.len(), complete);
        state.credit = state.credit.saturating_add(credit);
        state.recorded(built);
        pass.map(drop)
    }

    /// Tests the domain documents at `positions` (all when `None`), adding
    /// what it saves the scan to `credit`, or to `recording`, which may
    /// spend it; `Ok(false)` when the sink stopped it.
    fn domain<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        domain: &Domain,
        (positions, keys): (Option<&[u32]>, &mut Keys),
        mut recording: Option<&mut Recording>,
        credit: &mut u64,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<bool, Error> {
        let conjuncts = self.probe.conjuncts.len();
        let skipped = (
            scan_steps(1, conjuncts),
            scan_steps(self.probe.domain + 1, conjuncts),
        );
        let mut skips = Skips::new(domain, skipped);
        let mut all = (0_u32..).take(domain.documents.len());
        let mut some = positions.unwrap_or(&[]).iter().copied();
        let order: &mut dyn Iterator<Item = u32> = if positions.is_some() {
            &mut some
        } else {
            &mut all
        };
        for position in order {
            *credit = credit.saturating_add(skips.to(position as usize));
            let recorder: Option<&mut dyn Recorder<S>> = match recording.as_deref_mut() {
                Some(recording) => {
                    recording.at(position);
                    recording.earn(std::mem::take(credit));
                    Some(recording)
                }
                None => None,
            };
            let document = &domain.documents[position as usize];
            let (_, stop) = self.test(ev, document, (&mut *keys, recorder), credit, sink)?;
            if stop {
                flush(recording, credit);
                return Ok(false);
            }
        }
        *credit = credit.saturating_add(skips.end());
        flush(recording, credit);
        Ok(true)
    }

    /// Tests `document`, handing it to `sink` when kept, and adds what it
    /// saved the scan to `credit`; with `true` when the sink stops.
    fn test<'s, S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'s, S>,
        document: &Value,
        (keys, recorder): (&mut Keys, Option<&mut dyn Recorder<S>>),
        credit: &mut u64,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<(Tested, bool), Error> {
        // The step the scan takes per document.
        ev.tick()?;
        let scope = self.scope.framed(document, self.frame);
        let tested = document::test(ev, self.probe, &scope, keys, recorder)?;
        *credit = credit.saturating_add(tested.saved);
        let stop = tested.kept && sink(ev, document.clone())?.is_break();
        Ok((tested, stop))
    }
}

/// Hands what `credit` holds to `recording`, which may spend it.
fn flush(recording: Option<&mut Recording>, credit: &mut u64) {
    if let Some(recording) = recording {
        recording.earn(std::mem::take(credit));
    }
}
