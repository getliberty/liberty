//! The uses of a shared slot: evaluated, streamed, and what each is
//! charged.

use super::slots::Slot;
use crate::Error;
use crate::eval::{Consumer, Evaluator, Scope, Sink};
use crate::ir::Node;
use crate::source::DocumentSource;
use crate::value::{Container, Value};

/// A use of `node` (shared as `slot`) that takes its whole value.
pub(in crate::eval) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    slot: usize,
    node: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    match ev.slots().get(slot) {
        Slot::Evaluated { value, size, steps } => {
            charge_reuse(ev, &value, size, steps)?;
            Ok(value)
        }
        Slot::Seen | Slot::Streamed { .. } | Slot::Unshared => ev.eval(node, scope),
        Slot::Empty => {
            let (value, built) = build(ev, node, scope)?;
            let built = if ev.slots().reserve(built.held) {
                Slot::Evaluated {
                    value: value.clone(),
                    size: built.size,
                    steps: built.steps,
                }
            } else {
                Slot::Unshared
            };
            ev.slots().set(slot, built);
            Ok(value)
        }
    }
}

/// A use of `node` (shared as `slot`) that streams its elements to `sink`;
/// `Ok(false)` when it is not an array.
pub(in crate::eval) fn each<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    slot: usize,
    node: &Node,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    match ev.slots().get(slot) {
        Slot::Streamed { items, charges } => {
            let mut charged = 0;
            for (item, &charge) in items.iter().zip(charges.iter()) {
                charge_steps(ev, charge.saturating_sub(charged))?;
                charged = charge;
                if sink(ev, item.clone())?.is_break() {
                    break;
                }
            }
            Ok(true)
        }
        Slot::Evaluated { .. } | Slot::Unshared => ev.each(node, scope, sink, consumer),
        Slot::Empty => {
            let is_array = ev.each(node, scope, sink, consumer)?;
            ev.slots().set(slot, Slot::Seen);
            Ok(is_array)
        }
        Slot::Seen => build_streamed(ev, (slot, node), scope, consumer, sink),
    }
}

/// The second streamed use: streams `node` to `sink` as the unshared run
/// would, buffering the elements and their charges within the allowance;
/// caches them when the stream ran to its end.
fn build_streamed<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    (slot, node): (usize, &Node),
    scope: &Scope<'_>,
    consumer: Consumer,
    sink: &mut Sink<'_, 's, S>,
) -> Result<bool, Error> {
    let start = ev.budget().mark();
    // `None` once the stream outgrew the allowance.
    let mut buffer = Some((Vec::new(), Vec::new()));
    // The allowance the buffered elements hold, in bytes.
    let mut reserved = 0_u64;
    // Steps the consumer took, which are not the stream's.
    let mut consumed = 0_u64;
    let mut stopped = false;
    let mut buffered = |ev: &mut Evaluator<'s, S>, item: Value| {
        if let Some((items, charges)) = &mut buffer {
            let held = held_bytes(&item, 0, 0);
            if ev.slots().reserve(held) {
                reserved += held;
                let handed = items.len() as u64 + 1;
                let produced = ev.budget().steps_since(start).saturating_sub(consumed);
                charges.push(produced.min(handed));
                items.push(item.clone());
            } else {
                ev.slots().give_back(reserved);
                reserved = 0;
                buffer = None;
            }
        }
        let before = ev.budget().mark();
        let flow = sink(ev, item)?;
        consumed = consumed.saturating_add(ev.budget().steps_since(before));
        stopped = flow.is_break();
        Ok(flow)
    };
    let streamed = ev.each(node, scope, &mut buffered, consumer);
    let complete = matches!(streamed, Ok(true)) && !stopped;
    match (buffer, complete) {
        (Some((items, charges)), true) => {
            let built = Slot::Streamed {
                items: items.into(),
                charges: charges.into(),
            };
            ev.slots().set(slot, built);
        }
        (None, true) => ev.slots().set(slot, Slot::Unshared),
        (Some(_), false) => ev.slots().give_back(reserved),
        (None, false) => {}
    }
    streamed
}

/// What evaluating a node to keep its value cost (a cached or looked-up
/// value's build).
#[derive(Clone, Copy, Debug)]
pub(in crate::eval) struct Built {
    /// The live outputs the build left.
    pub(in crate::eval) size: u64,
    /// The steps the build took.
    pub(in crate::eval) steps: u64,
    /// The bytes the value holds ([`held_bytes`]).
    pub(in crate::eval) held: u64,
}

/// Evaluates `node` in `scope` as the uncached run does, measuring what the
/// build cost against the budget. `O(1)` besides the evaluation.
pub(in crate::eval) fn build<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    scope: &Scope<'_>,
) -> Result<(Value, Built), Error> {
    let mark = ev.budget().mark();
    let value = ev.eval(node, scope)?;
    let budget = ev.budget();
    let size = budget.outputs_since(mark);
    let built = Built {
        size,
        steps: budget.steps_since(mark),
        held: held_bytes(&value, size, budget.bytes_since(mark)),
    };
    Ok((value, built))
}

/// An evaluated reuse of `value`, whose build left `size` live outputs and
/// took `steps`: `min(weight, steps)` steps and `size` outputs (see the
/// module doc). `O(1)`.
pub(in crate::eval) fn charge_reuse<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &Value,
    size: u64,
    steps: u64,
) -> Result<(), Error> {
    charge_steps(ev, weight(value, size).min(steps))?;
    ev.budget().output_u64(size)
}

/// What a reused or cached value weighs, in O(1): its live outputs `size`,
/// or its own length if larger, at least 1.
pub(in crate::eval) fn weight(value: &Value, size: u64) -> u64 {
    let length = match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.len(),
        Value::Object(attributes) => attributes.len(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::DateTime(_) | Value::Path(_) => 1,
    };
    (length as u64).max(size).max(1)
}

/// The bytes a cached or looked-up `value` holds, in O(1): `built`, the
/// bytes its build left alive (`Budget::bytes_since`), or its own if more:
/// its `size` live outputs as array elements, or the value and its
/// elements (attributes) as [`Container`] charges them, or a string's
/// value and text.
pub(crate) fn held_bytes(value: &Value, size: u64, built: u64) -> u64 {
    let length = |n: usize| n as u64;
    let own = match value {
        Value::String(text) => length(text.len()),
        Value::Array(items) => Container::Array.bytes(length(items.len())),
        Value::Object(attributes) => Container::Object.bytes(length(attributes.len())),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::DateTime(_) | Value::Path(_) => 0,
    }
    .saturating_add(Value::HELD_BYTES);
    let outputs = Container::Array.element_bytes().saturating_mul(size);
    own.max(outputs).max(built)
}

/// `count` steps at once: a reuse's charge, against the budget and deadline.
fn charge_steps<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    count: u64,
) -> Result<(), Error> {
    let deadline = ev.context().deadline.as_deref();
    ev.budget().steps_by(count, deadline)
}

impl<S: DocumentSource + ?Sized> Evaluator<'_, S> {
    /// Reserves `bytes` from the shared-subquery cache allowance (`memory.cache`).
    pub(crate) fn reserve_cache(&mut self, bytes: u64) -> bool {
        self.slots().reserve(bytes)
    }

    /// Charges an evaluated reuse of a cached shared subquery (`eval::reuse`).
    pub(crate) fn charge_reuse(
        &mut self,
        value: &Value,
        size: u64,
        steps: u64,
    ) -> Result<(), Error> {
        charge_reuse(self, value, size, steps)
    }
}
