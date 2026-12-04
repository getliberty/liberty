//! What an operator builds and loops over, charged before it runs: text
//! against the byte budget (SEC-1), elements against the output budget,
//! and its loop against the step budget (SEC-15): a step per element
//! visited, a unit of work per byte copied. Every charge is computed from
//! lengths in `O(1)`, so nothing is allocated over a limit. Comparing and
//! hashing text is charged by the bytes it reads ([`compared_bytes`],
//! [`text_bytes`], [`Evaluator::read`]), one comparison at a time where an
//! operation compares many, so the deadline is polled between them.
//! Functions charge their own (`functions::`), through the evaluator's
//! charging methods defined here.

use super::budget::{Held, OutputMark, StepMeter, UNITS_PER_STEP};
use crate::Error;
use crate::eval::Evaluator;
use crate::semantics::{BinaryOp, Work};
use crate::source::DocumentSource;
use crate::value::{Container, Value};

impl<S: DocumentSource + ?Sized> Evaluator<'_, S> {
    /// `count` bytes of text about to be built, charged before they are
    /// allocated (SEC-1).
    pub(crate) fn text(&mut self, count: usize) -> Result<(), Error> {
        self.budget().text(count as u64)
    }

    /// Charges `count` bytes about to be allocated against `memory.output`.
    pub(crate) fn charge_bytes(&mut self, count: u64) -> Result<(), Error> {
        self.budget().text(count)
    }

    /// Steps taken since `mark`.
    pub(crate) fn steps_since(&mut self, mark: OutputMark) -> u64 {
        self.budget().steps_since(mark)
    }

    /// Live outputs counted since `mark`.
    pub(crate) fn outputs_since(&mut self, mark: OutputMark) -> u64 {
        self.budget().outputs_since(mark)
    }

    /// Live bytes counted since `mark`.
    pub(crate) fn bytes_since(&mut self, mark: OutputMark) -> u64 {
        self.budget().bytes_since(mark)
    }

    /// `units` of work inside one operation (SEC-15): bytes copied or
    /// scanned, a step per `UNITS_PER_STEP`, polling the deadline.
    pub(crate) fn work(&mut self, units: usize) -> Result<(), Error> {
        let deadline = self.context().deadline.as_deref();
        self.budget().work(units as u64, deadline)
    }

    /// `count` elements one operation visits: a step each (SEC-15),
    /// polling the deadline.
    pub(crate) fn visit(&mut self, count: usize) -> Result<(), Error> {
        let deadline = self.context().deadline.as_deref();
        self.budget().steps_by(count as u64, deadline)
    }

    /// The counts now: what follows can be measured ([`Evaluator::held_since`]).
    pub(crate) fn mark(&mut self) -> OutputMark {
        self.budget().mark()
    }

    /// Releases what was counted since `mark`: values dropped (a failed
    /// fold's). Its steps stay spent.
    pub(crate) fn release(&mut self, mark: OutputMark) {
        self.budget().release(mark);
    }

    /// The outputs and bytes still held of what was counted since `mark`.
    pub(crate) fn held_since(&mut self, mark: OutputMark) -> Held {
        self.budget().held_since(mark)
    }

    /// Releases `held`: values dropped out of the order they were counted
    /// in (`order()`'s sort keys).
    pub(crate) fn release_held(&mut self, held: Held) {
        self.budget().release_held(held);
    }

    /// `bytes` one comparison or hash reads inside an operation that has
    /// paid a step for it ([`compared_bytes`], [`text_bytes`]): a unit per
    /// byte, polling the deadline before the comparison runs (SEC-15, C2).
    /// A text costs its length on every comparison, however many
    /// references share it. Free below [`UNITS_PER_STEP`], which the step
    /// covers, so short keys add no call. `O(1)`.
    #[inline]
    pub(crate) fn read(&mut self, bytes: usize) -> Result<(), Error> {
        if (bytes as u64) < UNITS_PER_STEP {
            Ok(())
        } else {
            self.work(bytes)
        }
    }

    /// A meter that pays an operation's work to the step budget as it
    /// runs, for work not known before it starts (`match`).
    pub(crate) fn meter(&mut self) -> Work<StepMeter<'_>> {
        let deadline = self.context().deadline.as_deref();
        Work::new(StepMeter::new(self.budget(), deadline))
    }
}

/// Bytes of text comparing, hashing or matching `value` reads: a
/// string's or a path's. 0 for every other value: it compares in `O(1)`
/// (arrays and objects compare element by element, each charged on its
/// own). `O(1)`.
pub(crate) fn text_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Path(path) => path.as_str().len(),
        Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::DateTime(_)
        | Value::Array(_)
        | Value::Object(_) => 0,
    }
}

/// The most steps [`Evaluator::read`] charges for `bytes`, the carried
/// remainder included: what a caller that must not overspend reserves
/// before the read (`eval::join`). `O(1)`.
pub(crate) const fn read_steps(bytes: usize) -> u64 {
    if (bytes as u64) < UNITS_PER_STEP {
        0
    } else {
        work_steps(bytes)
    }
}

/// The most steps [`Evaluator::work`] charges for `units`, the carried
/// remainder included. `O(1)`.
pub(crate) const fn work_steps(units: usize) -> u64 {
    units as u64 / UNITS_PER_STEP + 1
}

/// Bytes comparing `a` with `b` reads (`==`, `<`, the order `order()`
/// sorts by, a hash probe that hits): at most the shorter text, 0 unless
/// both are text. `O(1)`.
pub(crate) fn compared_bytes(a: &Value, b: &Value) -> usize {
    text_bytes(a).min(text_bytes(b))
}

/// Bytes one hash-set or object-key probe with a text of `bytes` reads at
/// most: hashing it, then comparing it with an equal key on a hit. `O(1)`.
pub(crate) fn probe_bytes(bytes: usize) -> usize {
    bytes.saturating_mul(2)
}

/// Whether `left op right` costs more than its one step ([`binary`]): the
/// test that keeps comparisons of short values, the filter hot path, free
/// of the charging call.
#[inline]
pub(crate) fn costs(op: BinaryOp, left: &Value, right: &Value) -> bool {
    if matches!(op, BinaryOp::Add | BinaryOp::In) {
        return true;
    }
    compared_bytes(left, right) as u64 >= UNITS_PER_STEP
}

/// Charges `left op right` (`semantics::binary`) before it is applied.
///
/// - `+` on strings builds their concatenation: its bytes, and a unit per
///   byte copied. On arrays it copies every element, on objects every
///   attribute: outputs, as a splat counts them, and a step each.
/// - `in` on an array is charged as it runs (`nodes::operator::member`), not here.
/// - `in` on a path pattern runs its matcher over the text
///   (`PathPattern::match_units`).
/// - Comparing two texts reads up to the shorter one: a unit per byte.
///
/// Every other operator is `O(1)` and builds nothing.
#[inline(never)]
pub(crate) fn binary<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    op: BinaryOp,
    left: &Value,
    right: &Value,
) -> Result<(), Error> {
    match (op, left, right) {
        (BinaryOp::Add, Value::String(a), Value::String(b)) => {
            let bytes = a.len() + b.len();
            ev.work(bytes)?;
            ev.text(bytes)
        }
        (BinaryOp::Add, Value::Array(a), Value::Array(b)) => {
            let elements = a.len() + b.len();
            ev.visit(elements)?;
            ev.container(Container::Array)?;
            ev.output(elements)
        }
        (BinaryOp::Add, Value::Object(a), Value::Object(b)) => {
            let attributes = a.len() + b.len();
            ev.visit(attributes)?;
            ev.container(Container::Object)?;
            ev.attributes(attributes)
        }
        (BinaryOp::In, text, Value::Path(pattern)) => {
            ev.work(pattern.match_units(text_bytes(text)))
        }
        (
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessOrEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterOrEqual,
            _,
            _,
        ) => ev.work(compared_bytes(left, right)),
        _ => Ok(()),
    }
}
