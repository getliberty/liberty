//! The term's keys in one filter evaluation (`eval::join`): the same for
//! every document (each reads `^`, never `@`), so evaluated once, where
//! the scan first evaluates them, and read for every later document.
//!
//! **Not in the cache allowance.** They are held by the filter
//! evaluation, never in `eval::reuse`'s allowance: what the index saves
//! never depends on what else the evaluation caches, so sharing, which
//! caches more, never takes it away
//! (`tests/it/properties/sharing_limits.rs`). The `Invariant` cell
//! sharing may put around a key, and the member set its `in` hashes, draw
//! on the cache allowance exactly as they do in the shared scan: the
//! index adds nothing there.
//!
//! **Memory.** A held key set reserves its bytes from the join's index
//! allowance (the join share, as the domains and indexes do) and gives
//! them back when its filter evaluation ends. A set that does not fit is
//! not held: the key node is evaluated for every document, as the scan
//! evaluates it, with no credit. The plan keeps the `Invariant` cell
//! sharing may have put around a key (`lower::hoist::probe`), so with
//! sharing on an unheld key is a cell reuse, as in the shared scan, and
//! the run still charges no more than the scan; memory never makes a
//! query fail. Nested filter evaluations each hold at most one set, so
//! what keys hold is bounded by the allowance whatever the nesting.
//!
//! **Cost.** A read of a held key credits what the scan would have
//! charged to evaluate it again, as a reuse charges (`reuse::weight`, at
//! most the steps it took). Keys looked up by the filter evaluation
//! ([`Keys::lookup`]) were charged there and credit nothing.

use std::borrow::Cow;

use crate::Error;
use crate::eval::Evaluator;
use crate::eval::reuse::{build, held_bytes, weight};
use crate::eval::scope::Scope;
use crate::ir::{Node, NodeKind, Probe, Term};
use crate::source::DocumentSource;
use crate::value::Value;

/// The keys of one filter evaluation, shaped by its term.
pub(super) enum Keys {
    /// The plan has no term.
    None,
    /// A `Key` term's one key.
    Key(Memo<Value>),
    /// `references()`'s keys, one per argument.
    Ids(Memo<Vec<Value>>),
}

impl Keys {
    /// Not evaluated yet: the first document that reaches the term
    /// evaluates them.
    pub(super) fn lazy(term: Option<Term>) -> Self {
        match term {
            None => Self::None,
            Some(Term::Key { .. }) => Self::Key(Memo::default()),
            Some(Term::References) => Self::Ids(Memo::default()),
        }
    }

    /// The keys of `probe`'s term, evaluated by the filter evaluation in
    /// `scope` to look them up, held when they fit; ones that do not are
    /// handed to the first document tested, then evaluated per document. A
    /// constant is read without a step: the scan evaluates it per
    /// document, and the candidates are handed it.
    pub(super) fn lookup<S: DocumentSource + ?Sized>(
        ev: &mut Evaluator<'_, S>,
        probe: &Probe,
        scope: &Scope<'_>,
    ) -> Result<Self, Error> {
        let Some((term, node)) = probe.term_node() else {
            return Ok(Self::None);
        };
        let looked_up = |ev: &mut Evaluator<'_, S>, node: &Node| {
            let mark = ev.budget().mark();
            let (value, mut cost) = match ev.params().node_const(node) {
                Some(value) => (value.clone(), Cost::default()),
                None => evaluate(ev, node, scope)?,
            };
            ev.budget().release(mark);
            // Charged here: a read credits nothing.
            cost.reread = 0;
            cost.bytes = held_bytes(&value, 0, cost.bytes);
            Ok::<_, Error>((value, cost))
        };
        Ok(match (term, &node.kind) {
            (Term::Key { value: side, .. }, NodeKind::Binary(_, left, right)) => {
                let key = super::document::key_operand(side, left, right);
                let key = looked_up(ev, key)?;
                Self::Key(Memo::given(ev, key))
            }
            (Term::References, NodeKind::Call { args, .. }) => {
                let mut ids = (Vec::with_capacity(args.len()), Cost::default());
                for arg in args {
                    let (value, cost) = looked_up(ev, arg)?;
                    ids.0.push(value);
                    ids.1 += cost;
                }
                Self::Ids(Memo::given(ev, ids))
            }
            // The planner pairs each term with its node: nothing to look up.
            _ => Self::None,
        })
    }

    /// The held key values, to look up; `None` when none are held.
    pub(super) fn held(&self) -> Option<&[Value]> {
        match self {
            Self::None => None,
            Self::Key(memo) => memo.held.as_ref().map(std::slice::from_ref),
            Self::Ids(memo) => memo.held.as_deref(),
        }
    }

    /// `pass` (one filter evaluation) with these keys; then gives back
    /// what the held keys reserved, whatever `pass` returned.
    pub(super) fn within<'s, S: DocumentSource + ?Sized, T>(
        mut self,
        ev: &mut Evaluator<'s, S>,
        pass: impl FnOnce(&mut Evaluator<'s, S>, &mut Self) -> T,
    ) -> T {
        let result = pass(ev, &mut self);
        self.release(ev);
        result
    }

    /// Gives back what the held keys reserved: their filter evaluation
    /// ended.
    fn release<S: DocumentSource + ?Sized>(self, ev: &mut Evaluator<'_, S>) {
        let reserved = match self {
            Self::None => 0,
            Self::Key(memo) => memo.reserved,
            Self::Ids(memo) => memo.reserved,
        };
        ev.join().index_allowance.give_back(reserved);
    }
}

/// What a key set cost to evaluate.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Cost {
    /// The least the scan charges to evaluate it again.
    reread: u64,
    /// The bytes holding it keeps alive.
    bytes: u64,
}

impl std::ops::AddAssign for Cost {
    fn add_assign(&mut self, other: Self) {
        self.reread = self.reread.saturating_add(other.reread);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

/// One key set of one filter evaluation.
pub(super) struct Memo<T> {
    /// Held, within the index allowance: read by every later document.
    held: Option<T>,
    /// Evaluated by the lookup but not held: handed to the next document.
    once: Option<T>,
    /// Evaluated once already (held or not).
    evaluated: bool,
    reread: u64,
    /// Bytes of the index allowance the held set reserved.
    reserved: u64,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self {
            held: None,
            once: None,
            evaluated: false,
            reread: 0,
            reserved: 0,
        }
    }
}

impl<T: Clone> Memo<T> {
    /// A set the lookup evaluated, with what it `cost`: held if its bytes
    /// fit the index allowance, else handed to the first document only.
    fn given<S: DocumentSource + ?Sized>(
        ev: &mut Evaluator<'_, S>,
        (value, cost): (T, Cost),
    ) -> Self {
        let mut memo = Self {
            evaluated: true,
            ..Self::default()
        };
        if ev.join().index_allowance.reserve(cost.bytes) {
            memo.held = Some(value);
            memo.reread = cost.reread;
            memo.reserved = cost.bytes;
        } else {
            memo.once = Some(value);
        }
        memo
    }

    /// The set: held, read and credited to `saved`; else evaluated by
    /// `evaluate` (the first time, held if it fits).
    pub(super) fn get<'m, S: DocumentSource + ?Sized>(
        &'m mut self,
        ev: &mut Evaluator<'_, S>,
        saved: &mut u64,
        evaluate: impl FnOnce(&mut Evaluator<'_, S>) -> Result<(T, Cost), Error>,
    ) -> Result<Cow<'m, T>, Error> {
        if let Some(value) = self.held.take() {
            *saved += self.reread;
            return Ok(Cow::Borrowed(self.held.insert(value)));
        }
        if let Some(value) = self.once.take() {
            return Ok(Cow::Owned(value));
        }
        let (value, cost) = evaluate(ev)?;
        if self.evaluated || !ev.join().index_allowance.reserve(cost.bytes) {
            // Not held: evaluated per document, as the scan does.
            self.evaluated = true;
            return Ok(Cow::Owned(value));
        }
        self.evaluated = true;
        self.reread = cost.reread;
        self.reserved = cost.bytes;
        Ok(Cow::Borrowed(self.held.insert(value)))
    }
}

/// `node`'s value in `scope`, as the scan evaluates it, and what it cost.
/// `O(1)` besides the evaluation.
pub(super) fn evaluate<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    scope: &Scope<'_>,
) -> Result<(Value, Cost), Error> {
    let (value, built) = build(ev, node, scope)?;
    let cost = Cost {
        reread: weight(&value, built.size).min(built.steps),
        // What it built, or its structure, whichever is more.
        bytes: built.held,
    };
    Ok((value, cost))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{Cost, Keys, Memo};
    use crate::eval::{EvalContext, Evaluator};
    use crate::source::MemorySource;
    use crate::value::{DateTime, Value};

    /// Reads a key set of 100 bytes twice with the index allowance at
    /// `allowance`: whether the second read was held, the evaluations, the
    /// credit, and the allowance left before and after the release.
    fn twice(allowance: u64) -> (bool, u32, u64, u64, u64) {
        let source = MemorySource::default();
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits.memory.join = allowance;
        let mut ev = Evaluator::new(&source, &cx);
        let mut memo = Memo::<Value>::default();
        let (mut evaluations, mut saved, mut held) = (0, 0, false);
        for _ in 0..2 {
            let key = memo.get(&mut ev, &mut saved, |_| {
                evaluations += 1;
                Ok((
                    Value::Null,
                    Cost {
                        reread: 3,
                        bytes: 100,
                    },
                ))
            });
            held = matches!(key, Ok(Cow::Borrowed(_)));
        }
        let left = ev.join().index_allowance.left();
        Keys::Key(memo).release(&mut ev);
        (
            held,
            evaluations,
            saved,
            left,
            ev.join().index_allowance.left(),
        )
    }

    #[test]
    fn a_key_set_that_fits_is_held_and_its_bytes_given_back() {
        assert_eq!(twice(1_000), (true, 1, 3, 900, 1_000));
    }

    #[test]
    fn a_key_set_over_the_allowance_is_evaluated_per_document_without_credit() {
        assert_eq!(twice(99), (false, 2, 0, 99, 99));
    }
}
