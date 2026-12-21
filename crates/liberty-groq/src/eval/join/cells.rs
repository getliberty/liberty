//! `NodeKind::Invariant`: one value per filter evaluation.
//!
//! A cell holds the value its node had in one frame (one evaluation of the
//! filter whose predicate it sits in). A use in the same frame reuses it,
//! charged as a shared slot's evaluated reuse (`reuse::charge_reuse`): no
//! more than evaluating the node again, so a cell never makes a query fail
//! a limit the uncached run passes. A use in another frame evaluates the
//! node, as without the cell, and replaces it. The value is held within
//! the cache allowance; one that does not fit is not kept. A streamed use
//! evaluates the node, uncached (`Evaluator::each`). `O(1)` per use
//! besides the node's own evaluation.

use crate::Error;
use crate::eval::nodes::traverse;
use crate::eval::reuse::{Built, build, charge_reuse};
use crate::eval::scope::{Frame, Scope};
use crate::eval::{Consumer, Evaluator, Flow, Sink};
use crate::ir::Node;
use crate::source::DocumentSource;
use crate::value::Value;

/// The cells of one evaluation, by `Invariant` slot number.
#[derive(Debug, Default)]
pub(crate) struct Cells {
    cells: Vec<Option<Cell>>,
}

#[derive(Clone, Debug)]
struct Cell {
    frame: Frame,
    value: Value,
    /// What the value cost to build, and the allowance it holds.
    built: Built,
}

impl Cells {
    /// The value of `slot` in `frame`, if it was built there.
    fn get(&self, slot: usize, frame: Frame) -> Option<Cell> {
        self.cells
            .get(slot)?
            .as_ref()
            .filter(|cell| cell.frame == frame)
            .cloned()
    }

    /// Empties `slot`; the allowance its value held.
    fn take(&mut self, slot: usize) -> u64 {
        self.cells
            .get_mut(slot)
            .and_then(Option::take)
            .map_or(0, |cell| cell.built.held)
    }

    fn set(&mut self, slot: usize, cell: Cell) {
        if self.cells.len() <= slot {
            self.cells.resize(slot + 1, None);
        }
        self.cells[slot] = Some(cell);
    }
}

/// A use of `node` (an `Invariant` as `slot`) that takes its whole value.
pub(crate) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    slot: usize,
    node: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let frame = scope.frame;
    if frame == Frame::NONE {
        return ev.eval(node, scope);
    }
    if let Some(cell) = ev.join().cells.get(slot, frame) {
        charge_reuse(ev, &cell.value, cell.built.size, cell.built.steps)?;
        return Ok(cell.value);
    }
    let (value, built) = build(ev, node, scope)?;
    let released = ev.join().cells.take(slot);
    ev.slots().give_back(released);
    if ev.slots().reserve(built.held) {
        let cell = Cell {
            frame,
            value: value.clone(),
            built,
        };
        ev.join().cells.set(slot, cell);
    }
    Ok(value)
}

/// `base[predicate]` (groq-js `Filter`): keeps an element only when the
/// predicate is exactly `true`. The predicate scopes of one call share a
/// fresh frame, which its `Invariant` cells are keyed by (above).
pub(crate) fn filter<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    (base, predicate): (&Node, &Node),
    this: &Value,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    let frame = ev.join().next_frame();
    let mut matching = |ev: &mut Evaluator<'s, S>, item: Value| {
        if ev.condition(predicate, &scope.framed(&item, frame))? {
            sink(ev, item)
        } else {
            Ok(Flow::Continue(()))
        }
    };
    traverse::stream(ev, base, this, scope, &mut matching, consumer)
}
