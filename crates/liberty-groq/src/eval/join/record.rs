//! Recording a term's hash index (`index::KeyIndex`) during a pass that
//! tests every domain document anyway (`scan`): each document's value of
//! the term, or the ids it references, as `document::test` evaluates it,
//! keyed in domain order. `O(D + E)` for `D` documents and `E` entries,
//! on top of the pass.
//!
//! **Cost.** The recording charges the real work it adds to the pass: a
//! step per entry and the bytes its key hashes, and for `references()` a
//! step per value walked past the first match. It spends only what the
//! slot saved the scan before (`credit`, `scan`): before each charge it
//! checks the charge fits, and stops when it does not, so the run with
//! the index never charges more than the scan. Memory is reserved from
//! the index allowance before each entry is added.

use std::sync::Arc;

use foldhash::fast::RandomState;

use super::document::Recorder;
use super::index::{Grouping, KeyIndex, Refused, Reservation, keyed, text_key};
use crate::Error;
use crate::eval::{Evaluator, read_steps};
use crate::functions::ReferenceRecorder;
use crate::ir::{KeyTest, Term};
use crate::source::DocumentSource;
use crate::value::Value;

/// Why a recording stopped before the end of its pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    /// It would have spent more than the slot saved; a whole recording
    /// would take about this much credit.
    Credit(u64),
    /// It did not fit what was left of the index allowance; a whole
    /// recording needs at least `need` bytes of it.
    Memory { need: u64 },
    /// Its positions would not fit `u32`: it never fits.
    Positions,
    /// The sink stopped the pass before its end.
    Sink,
}

/// Why a recording stopped, as it runs.
#[derive(Clone, Copy, Debug)]
enum Halt {
    Credit,
    Refused(Refused),
}

/// One recording of a term index.
pub(super) struct Recording {
    term: Term,
    hasher: RandomState,
    grouping: Grouping,
    reserved: Reservation,
    /// The steps it may still charge.
    credit: u64,
    /// The steps it charged.
    spent: u64,
    /// The documents it recorded.
    recorded: u32,
    /// The domain position of the document being tested.
    position: u32,
    stopped: Option<Halt>,
}

impl Recording {
    pub(super) fn new(term: Term, hasher: RandomState, credit: u64) -> Self {
        Self {
            term,
            hasher,
            grouping: Grouping::default(),
            reserved: Reservation::default(),
            credit,
            spent: 0,
            recorded: 0,
            position: 0,
            stopped: None,
        }
    }

    /// The next document tested is at `position` in the domain.
    pub(super) fn at(&mut self, position: u32) {
        self.position = position;
        if self.stopped.is_none() {
            self.recorded = position;
        }
    }

    /// `steps` more the pass saved the scan, which it may spend.
    pub(super) fn earn(&mut self, steps: u64) {
        self.credit = self.credit.saturating_add(steps);
    }

    /// The credit left, and the index if the pass was `complete` and
    /// recorded every one of its `documents`; what a stopped recording
    /// reserved is given back. One stopped for want of credit says how
    /// much credit a whole one would take, at the rate it spent.
    pub(super) fn finish<S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'_, S>,
        documents: usize,
        complete: bool,
    ) -> (u64, Result<Arc<KeyIndex>, Stop>) {
        let credit = self.credit;
        let stop = match self.stopped {
            Some(Halt::Refused(Refused::Memory { need })) => Some(Stop::Memory { need }),
            Some(Halt::Refused(Refused::Positions)) => Some(Stop::Positions),
            Some(Halt::Credit) => {
                let done = u64::from(self.recorded).max(1);
                Some(Stop::Credit(
                    self.spent.saturating_mul(documents as u64) / done,
                ))
            }
            None if !complete => Some(Stop::Sink),
            None => None,
        };
        if let Some(stop) = stop {
            self.reserved.release(ev);
            return (credit, Err(stop));
        }
        // `None` only past `u32` positions, which `Grouping::add` refuses.
        if let Some(index) = self.grouping.finish() {
            return (credit, Ok(Arc::new(index)));
        }
        self.reserved.release(ev);
        (credit, Err(Stop::Positions))
    }

    /// Spends `steps` of the credit; `false`, stopping, when they do not fit.
    fn spend(&mut self, steps: u64) -> bool {
        match self.credit.checked_sub(steps) {
            Some(left) if self.stopped.is_none() => {
                self.credit = left;
                self.spent += steps;
                true
            }
            _ => {
                self.stopped.get_or_insert(Halt::Credit);
                false
            }
        }
    }

    /// Adds the document under the hashed key of a text of `bytes`: a step
    /// and the bytes the hash reads.
    fn add<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        (hash, bytes): (u64, usize),
    ) -> Result<(), Error> {
        if !self.spend(1 + read_steps(bytes)) {
            return Ok(());
        }
        ev.visit(1)?;
        ev.read(bytes)?;
        if let Err(refused) = self
            .grouping
            .add(ev, &mut self.reserved, hash, self.position)
        {
            self.stopped = Some(Halt::Refused(refused));
        }
        Ok(())
    }

    /// Adds the document to those with no key: a step.
    fn add_other<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<(), Error> {
        if !self.spend(1) {
            return Ok(());
        }
        ev.visit(1)?;
        if let Err(refused) = self
            .grouping
            .add_other(ev, &mut self.reserved, self.position)
        {
            self.stopped = Some(Halt::Refused(refused));
        }
        Ok(())
    }
}

impl<S: DocumentSource + ?Sized> Recorder<S> for Recording {
    fn value(&mut self, ev: &mut Evaluator<'_, S>, value: &Value) -> Result<(), Error> {
        let Term::Key { test, .. } = self.term else {
            return Ok(());
        };
        match (test, value) {
            (KeyTest::Equal | KeyTest::In, value) => {
                if let Some(key) = keyed(&self.hasher, value) {
                    self.add(ev, key)?;
                }
            }
            (KeyTest::Contains, Value::Array(items)) => {
                for item in items.iter() {
                    if self.stopped.is_some() {
                        break;
                    }
                    if let Some(key) = keyed(&self.hasher, item) {
                        self.add(ev, key)?;
                    }
                }
            }
            // `key in value` is null for a value that is not an array.
            (KeyTest::Contains, _) => self.add_other(ev)?,
        }
        Ok(())
    }

    fn references(&mut self) -> &mut dyn ReferenceRecorder<S> {
        self
    }
}

impl<S: DocumentSource + ?Sized> ReferenceRecorder<S> for Recording {
    fn record(&mut self, ev: &mut Evaluator<'_, S>, id: &Arc<str>) -> Result<bool, Error> {
        let key = (text_key(&self.hasher, id), id.len());
        self.add(ev, key)?;
        Ok(self.stopped.is_none())
    }

    fn extra(&self) -> usize {
        if self.stopped.is_some() {
            return 0;
        }
        // Saturating: no walk visits more values than `usize` counts.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to usize::MAX first"
        )]
        let extra = self.credit.min(usize::MAX as u64) as usize;
        extra
    }

    fn pay(&mut self, nodes: usize) {
        // The walk visits no more than `extra` allowed.
        self.credit = self.credit.saturating_sub(nodes as u64);
        self.spent += nodes as u64;
    }

    fn finish(&mut self, complete: bool) {
        if !complete {
            self.stopped.get_or_insert(Halt::Credit);
        }
    }
}
