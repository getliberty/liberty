//! One document tested against an indexed filter: its conjuncts in order,
//! up to the first `false`, as `&&` evaluates them; kept when every one is
//! exactly `true`.
//!
//! Each conjunct is evaluated and charged as the scan evaluates it, except
//! where this charges less, which [`Tested::saved`] counts (the least the
//! scan would have charged for it):
//!
//! - the `&&` nodes take no step (the plan holds the conjuncts);
//! - a domain conjunct `path == constant` (`_type == "movie"`) reads the
//!   path directly, charged as the evaluator charges each attribute and
//!   the comparison, without the steps of `==` and of the constant;
//! - the term's keys are evaluated once per filter evaluation, where the
//!   scan first evaluates them, and read for every later document without
//!   a reuse's charge, or looked up by the filter evaluation (`keys`).
//!
//! The term's value, or the ids a document references, can be handed to a
//! [`Recorder`] as it is evaluated: a term index is built from the
//! evaluation the scan does anyway (`record`).

use super::keys::{Cost, Keys, evaluate};
use crate::Error;
use crate::eval::nodes::operator;
use crate::eval::nodes::operator::operand::{attribute, is_path};
use crate::eval::scope::Scope;
use crate::eval::{Evaluator, compared_bytes};
use crate::functions::{ReferenceRecorder, has_reference};
use crate::ir::{Node, NodeKind, Probe, Side, Term};
use crate::semantics::{BinaryOp, Operator, equal};
use crate::source::DocumentSource;
use crate::value::Value;

/// What testing one document found.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tested {
    /// Every conjunct is `true`: the filter keeps the document.
    pub(super) kept: bool,
    /// No domain conjunct is `false`.
    pub(super) in_domain: bool,
    /// The least steps the scan would have charged that this did not.
    pub(super) saved: u64,
}

/// What a pass records of the term as each document is tested.
pub(super) trait Recorder<S: DocumentSource + ?Sized>: ReferenceRecorder<S> {
    /// The document's value of a `Key` term.
    fn value(&mut self, ev: &mut Evaluator<'_, S>, value: &Value) -> Result<(), Error>;

    /// As the walk's recorder.
    fn references(&mut self) -> &mut dyn ReferenceRecorder<S>;
}

/// The least steps the scan charges a document for which it evaluates
/// `evaluated` of `conjuncts` conjuncts: the document's step, a step per
/// conjunct, and its `&&` nodes. `O(1)`.
pub(super) fn scan_steps(evaluated: usize, conjuncts: usize) -> u64 {
    1 + evaluated as u64 + and_nodes(evaluated, conjuncts)
}

/// The least `&&` nodes the scan evaluates for `evaluated` of `conjuncts`
/// conjuncts: the root, and one between each two evaluated conjuncts.
fn and_nodes(evaluated: usize, conjuncts: usize) -> u64 {
    if conjuncts < 2 {
        return 0;
    }
    evaluated.saturating_sub(1).max(1) as u64
}

/// Tests the document `scope.this` against `probe`'s conjuncts, handing
/// the term to `recorder`.
pub(super) fn test<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    probe: &Probe,
    scope: &Scope<'_>,
    keys: &mut Keys,
    mut recorder: Option<&mut dyn Recorder<S>>,
) -> Result<Tested, Error> {
    let mut tested = Tested {
        kept: true,
        in_domain: true,
        saved: 0,
    };
    let mut evaluated = 0;
    for (position, conjunct) in probe.conjuncts.iter().enumerate() {
        evaluated += 1;
        let value = if position < probe.domain {
            domain(ev, conjunct, scope, &mut tested.saved)?
        } else if position == probe.domain
            && let Some(term) = probe.term
        {
            let recorder = recorder.take();
            self::term(
                ev,
                (term, conjunct),
                scope,
                keys,
                recorder,
                &mut tested.saved,
            )?
        } else {
            ev.inspect(conjunct, scope, Value::as_bool)?
        };
        match value {
            Some(true) => {}
            Some(false) => {
                tested.kept = false;
                tested.in_domain = position >= probe.domain;
                break;
            }
            None => tested.kept = false,
        }
    }
    tested.saved += and_nodes(evaluated, probe.conjuncts.len());
    Ok(tested)
}

/// A domain conjunct's value for `scope.this`, as a boolean if it is one.
fn domain<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    conjunct: &Node,
    scope: &Scope<'_>,
    saved: &mut u64,
) -> Result<Option<bool>, Error> {
    if let NodeKind::Binary(Operator::Modern(BinaryOp::Equal), left, right) = &conjunct.kind {
        let params = ev.params();
        let read = if let Some(constant) = params.node_const(right) {
            Some((&**left, constant))
        } else {
            params.node_const(left).map(|constant| (&**right, constant))
        };
        if let Some((path, constant)) = read
            && is_path(path)
        {
            let value = attribute(ev, path, scope.this)?;
            ev.read(compared_bytes(value, constant))?;
            // The steps of `==` and of the constant.
            *saved += 2;
            return Ok(Some(equal(value, constant)));
        }
    }
    ev.inspect(conjunct, scope, Value::as_bool)
}

/// The term's value for `scope.this`, evaluated as the evaluator evaluates
/// its `Binary` or `Call` node, its keys read from `keys`.
fn term<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (term, conjunct): (Term, &Node),
    scope: &Scope<'_>,
    keys: &mut Keys,
    recorder: Option<&mut dyn Recorder<S>>,
    saved: &mut u64,
) -> Result<Option<bool>, Error> {
    match (&conjunct.kind, term, keys) {
        (NodeKind::Binary(op, left, right), Term::Key { value: side, .. }, Keys::Key(memo)) => {
            fused(ev, |ev| {
                let document = ev.eval(document_operand(side, left, right), scope)?;
                let node = key_operand(side, left, right);
                let key = memo.get(ev, saved, |ev| evaluate(ev, node, scope))?;
                if let Some(recorder) = recorder {
                    recorder.value(ev, &document)?;
                }
                let left = match side {
                    Side::Left => &document,
                    Side::Right => &*key,
                };
                let right_value = match side {
                    Side::Left => &*key,
                    Side::Right => &document,
                };
                operator::apply(ev, *op, left, (right_value, right))
            })
        }
        (NodeKind::Call { args, .. }, Term::References, Keys::Ids(memo)) => fused(ev, |ev| {
            let ids = memo.get(ev, saved, |ev| {
                let mut ids = (Vec::with_capacity(args.len()), Cost::default());
                for arg in args {
                    let (value, cost) = evaluate(ev, arg, scope)?;
                    ids.0.push(value);
                    ids.1 += cost;
                }
                Ok(ids)
            })?;
            let recorder = recorder.map(Recorder::references);
            Ok(Value::Bool(has_reference(ev, scope.this, &ids, recorder)?))
        }),
        // The planner pairs each term with its node (`lower::hoist::probe`)
        // and `Keys::lazy` its keys; anything else is evaluated as is.
        _ => ev.inspect(conjunct, scope, Value::as_bool),
    }
}

/// A fused term's value from `f`: the step `eval` takes for the node, and
/// what `f` materialises released, as `Evaluator::reduce` releases a
/// scalar's operands.
fn fused<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    f: impl FnOnce(&mut Evaluator<'_, S>) -> Result<Value, Error>,
) -> Result<Option<bool>, Error> {
    ev.tick()?;
    let mark = ev.mark();
    let value = f(ev)?;
    ev.release(mark);
    Ok(value.as_bool())
}

/// The operand of a `Key` term's `Binary` that is the document's value.
fn document_operand<'n>(side: Side, left: &'n Node, right: &'n Node) -> &'n Node {
    match side {
        Side::Left => left,
        Side::Right => right,
    }
}

/// The operand of a `Key` term's `Binary` that is its key.
pub(super) fn key_operand<'n>(side: Side, left: &'n Node, right: &'n Node) -> &'n Node {
    match side {
        Side::Left => right,
        Side::Right => left,
    }
}
