//! Step, output, byte and deadline accounting for one evaluation: the one
//! budget every limit of `QueryLimits` that evaluation enforces is counted
//! in (`eval::reuse` charges reuses against it too).

use liberty_core::QueryLimits;

use crate::eval::Deadline;
use crate::semantics::Meter;
use crate::value::Container;
use crate::{Error, LimitExceeded};

/// Steps between two deadline polls.
const DEADLINE_POLL_INTERVAL: u64 = 1_024;

/// Units of work inside one operation (a byte copied or scanned, an
/// element visited, a `match` comparison) that cost one step (SEC-15): a
/// step is about one expression evaluated, some tens of nanoseconds.
pub(crate) const UNITS_PER_STEP: u64 = 64;

/// The counts at one point of an evaluation: to release the values a
/// condition materialised ([`Budget::release`]), to measure what a subtree
/// cost ([`Budget::steps_since`], [`Budget::outputs_since`]), or to carry
/// what compiling a query charged into its evaluations ([`Budget::resume`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputMark {
    outputs: u64,
    steps: u64,
    bytes: u64,
}

impl OutputMark {
    /// The bytes of built text live at this point.
    pub(crate) const fn bytes(self) -> u64 {
        self.bytes
    }
}

/// Counts the work of one evaluation against its [`QueryLimits`].
///
/// Steps count all work: one per expression, and one per
/// [`UNITS_PER_STEP`] units of work inside an operation ([`Budget::work`]).
/// Outputs count the values materialised and still alive: values a
/// condition or a scalar-returning node materialised are released once it
/// has been decided, so the output limit bounds what the result (and the
/// nodes being evaluated) hold at once, not the total ever built. Bytes
/// count the text the evaluation built and still holds, charged before it
/// is allocated ([`Budget::text`]) and released with outputs; a scalar
/// result keeps the bytes of its own text ([`Budget::release_keeping`]).
/// Text shared by reference (a parameter, a stored field, a reused value)
/// is not built and costs no bytes here; the serialised result is bounded
/// separately, by the same limit (`Value::to_json_bytes`). How a reused
/// shared subquery is charged: `eval::reuse`. Every charge is `O(1)`.
#[derive(Debug)]
pub(crate) struct Budget {
    steps: u64,
    /// Live outputs; [`Budget::release`] drops those past a mark.
    outputs: u64,
    /// Live bytes of built text; released with outputs.
    bytes: u64,
    /// Units of work not yet worth a whole step.
    units: u64,
    limits: QueryLimits,
}

impl Budget {
    pub(crate) fn new(limits: QueryLimits) -> Self {
        Self {
            steps: 0,
            outputs: 0,
            bytes: 0,
            units: 0,
            limits,
        }
    }

    /// A budget that has charged the steps and bytes of `charged` (what
    /// compiling the query folded: the work, and the memory of the
    /// constants its tree holds, `Query`), against `limits`: an error when
    /// they are already over them (compiling folds under its own limits),
    /// so no evaluation runs past a limit until something happens to
    /// check it. Its outputs are not carried: the output limit counts the
    /// values an evaluation materialises, and a constant's memory is
    /// bounded by its bytes.
    pub(crate) fn resume(limits: QueryLimits, charged: OutputMark) -> Result<Self, Error> {
        let mut budget = Self::new(limits);
        budget.steps_by(charged.steps, None)?;
        budget.bytes(charged.bytes)?;
        Ok(budget)
    }

    /// One step; polls `deadline` every [`DEADLINE_POLL_INTERVAL`] steps.
    pub(crate) fn tick(&mut self, deadline: Option<&dyn Deadline>) -> Result<(), Error> {
        self.steps_by(1, deadline)
    }

    /// `count` steps at once; polls `deadline` when they cross a poll
    /// interval boundary.
    pub(crate) fn steps_by(
        &mut self,
        count: u64,
        deadline: Option<&dyn Deadline>,
    ) -> Result<(), Error> {
        let before = self.steps;
        self.steps = self.steps.saturating_add(count);
        if self.steps > self.limits.max_steps {
            return Err(Error::Limit(LimitExceeded::Steps {
                limit: self.limits.max_steps,
            }));
        }
        if self.steps / DEADLINE_POLL_INTERVAL != before / DEADLINE_POLL_INTERVAL
            && deadline.is_some_and(Deadline::expired)
        {
            return Err(Error::Limit(LimitExceeded::Deadline));
        }
        Ok(())
    }

    /// `units` of work inside one operation, a step per [`UNITS_PER_STEP`]
    /// (the remainder carries over); polls `deadline` as
    /// [`Budget::steps_by`] does.
    pub(crate) fn work(
        &mut self,
        units: u64,
        deadline: Option<&dyn Deadline>,
    ) -> Result<(), Error> {
        let units = self.units.saturating_add(units);
        self.units = units % UNITS_PER_STEP;
        self.steps_by(units / UNITS_PER_STEP, deadline)
    }

    /// `count` bytes of text about to be built: charged before the text is
    /// allocated, so over the limit nothing is.
    pub(crate) fn text(&mut self, count: u64) -> Result<(), Error> {
        self.bytes(count)
    }

    /// `count` bytes about to be held, against `memory.output`.
    fn bytes(&mut self, count: u64) -> Result<(), Error> {
        let bytes = self.bytes.saturating_add(count);
        if bytes > self.limits.memory.output {
            return Err(Error::Limit(LimitExceeded::OutputBytes {
                limit: self.limits.memory.output,
            }));
        }
        self.bytes = bytes;
        Ok(())
    }

    /// The steps taken since `mark`.
    pub(crate) fn steps_since(&self, mark: OutputMark) -> u64 {
        self.steps.saturating_sub(mark.steps)
    }

    /// The live bytes counted since `mark`.
    pub(crate) fn bytes_since(&self, mark: OutputMark) -> u64 {
        self.bytes.saturating_sub(mark.bytes)
    }

    /// The live outputs counted since `mark`.
    pub(crate) fn outputs_since(&self, mark: OutputMark) -> u64 {
        self.outputs.saturating_sub(mark.outputs)
    }

    /// `count` more values materialised into a result, as array elements.
    pub(crate) fn output(&mut self, count: usize) -> Result<(), Error> {
        self.output_u64(count as u64)
    }

    /// [`Budget::output`] for a count already held as a `u64`. Each value
    /// holds [`Container::element_bytes`] of an array.
    pub(crate) fn output_u64(&mut self, count: u64) -> Result<(), Error> {
        self.output_in(Container::Array, count)
    }

    /// `count` more values materialised into a result as elements
    /// (attributes) of `container`, each holding its
    /// [`Container::element_bytes`].
    pub(crate) fn output_in(&mut self, container: Container, count: u64) -> Result<(), Error> {
        self.outputs = self.outputs.saturating_add(count);
        self.check_outputs()?;
        self.bytes(count.saturating_mul(container.element_bytes()))
    }

    /// A `container` about to be built: its [`Container::empty_bytes`].
    pub(crate) fn container(&mut self, container: Container) -> Result<(), Error> {
        self.bytes(container.empty_bytes())
    }

    fn check_outputs(&self) -> Result<(), Error> {
        if self.outputs > self.limits.max_output_values {
            return Err(Error::Limit(LimitExceeded::OutputSize {
                limit: self.limits.max_output_values,
            }));
        }
        Ok(())
    }

    /// The current counts.
    pub(crate) fn mark(&self) -> OutputMark {
        OutputMark {
            outputs: self.outputs,
            steps: self.steps,
            bytes: self.bytes,
        }
    }

    /// Releases every output counted since `mark`: the values were
    /// temporaries and have been dropped.
    pub(crate) fn release(&mut self, mark: OutputMark) {
        self.outputs = self.outputs.min(mark.outputs);
        self.bytes = self.bytes.min(mark.bytes);
    }

    /// [`Budget::release`] for a scalar result `kept` bytes long (text; 0
    /// for any other scalar): of the bytes built since `mark`, it keeps at
    /// most its own. Branch-free: it runs once per scalar node.
    pub(crate) fn release_keeping(&mut self, mark: OutputMark, kept: u64) {
        let built = self.bytes.saturating_sub(mark.bytes);
        self.outputs = self.outputs.min(mark.outputs);
        self.bytes = self.bytes.min(mark.bytes) + built.min(kept);
    }

    /// The outputs and bytes still held of what was counted since `mark`.
    pub(crate) fn held_since(&self, mark: OutputMark) -> Held {
        Held {
            outputs: self.outputs.saturating_sub(mark.outputs),
            bytes: self.bytes.saturating_sub(mark.bytes),
        }
    }

    /// Releases `held`: values dropped that were counted out of order
    /// (sort keys, dropped after the sort while the sorted items live on).
    pub(crate) fn release_held(&mut self, held: Held) {
        self.outputs = self.outputs.saturating_sub(held.outputs);
        self.bytes = self.bytes.saturating_sub(held.bytes);
    }

    /// Steps taken so far.
    pub(crate) fn steps(&self) -> u64 {
        self.steps
    }
}

/// Outputs and bytes some values hold ([`Budget::held_since`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    outputs: u64,
    bytes: u64,
}

impl std::ops::AddAssign for Held {
    fn add_assign(&mut self, other: Self) {
        self.outputs = self.outputs.saturating_add(other.outputs);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

/// Pays work to a [`Budget`] as it happens ([`Budget::work`]): the
/// evaluator's [`Meter`] (SEC-15).
pub(crate) struct StepMeter<'b> {
    budget: &'b mut Budget,
    deadline: Option<&'b dyn Deadline>,
}

impl<'b> StepMeter<'b> {
    pub(crate) fn new(budget: &'b mut Budget, deadline: Option<&'b dyn Deadline>) -> Self {
        Self { budget, deadline }
    }
}

impl Meter for StepMeter<'_> {
    type Stop = Error;

    fn pay(&mut self, units: u64) -> Result<(), Error> {
        self.budget.work(units, self.deadline)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{Budget, UNITS_PER_STEP};
    use crate::value::Container;
    use liberty_core::{Limits, QueryLimits};

    use crate::eval::Deadline;
    use crate::{Error, LimitExceeded};

    struct Flag(AtomicBool);

    impl Deadline for Flag {
        fn expired(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn limits(max_steps: u64, max_output_values: u64) -> QueryLimits {
        QueryLimits {
            max_steps,
            max_output_values,
            ..Limits::DEFAULT.query
        }
    }

    #[test]
    fn steps_are_bounded() {
        let mut budget = Budget::new(limits(2, 10));
        assert!(budget.tick(None).is_ok());
        assert!(budget.tick(None).is_ok());
        assert!(matches!(
            budget.tick(None),
            Err(Error::Limit(LimitExceeded::Steps { limit: 2 }))
        ));
        assert_eq!(budget.steps(), 3);
    }

    #[test]
    fn outputs_are_bounded() {
        let mut budget = Budget::new(limits(10, 3));
        assert!(budget.output(3).is_ok());
        assert!(matches!(
            budget.output(1),
            Err(Error::Limit(LimitExceeded::OutputSize { limit: 3 }))
        ));
    }

    #[test]
    fn marks_measure_steps_and_live_outputs() {
        let mut budget = Budget::new(limits(10, 10));
        let mark = budget.mark();
        assert!(budget.tick(None).is_ok());
        assert!(budget.steps_by(2, None).is_ok());
        assert!(budget.output(3).is_ok());
        assert_eq!(
            (budget.steps_since(mark), budget.outputs_since(mark)),
            (3, 3)
        );
        assert!(matches!(
            budget.steps_by(8, None),
            Err(Error::Limit(LimitExceeded::Steps { limit: 10 }))
        ));
    }

    #[test]
    fn released_outputs_are_counted_again_from_the_mark() {
        let mut budget = Budget::new(limits(10, 3));
        assert!(budget.output(1).is_ok());
        let mark = budget.mark();
        assert!(budget.output(2).is_ok());
        budget.release(mark);
        assert!(budget.output(2).is_ok());
        assert!(budget.output(1).is_err());
    }

    #[test]
    fn text_is_charged_before_it_is_built_and_released_with_outputs() {
        let mut budget = Budget::new(QueryLimits {
            memory: liberty_core::EvaluationMemory {
                output: 10,
                ..liberty_core::EvaluationMemory::DEFAULT
            },
            ..Limits::DEFAULT.query
        });
        let mark = budget.mark();
        assert!(budget.text(6).is_ok());
        assert!(matches!(
            budget.text(5),
            Err(Error::Limit(LimitExceeded::OutputBytes { limit: 10 }))
        ));
        budget.release_keeping(mark, 4);
        assert!(budget.text(6).is_ok(), "the result kept 4 of 6 bytes");
        assert!(budget.text(1).is_err());
        budget.release(mark);
        assert!(budget.text(10).is_ok());
    }

    #[test]
    fn every_output_holds_its_value_bytes() {
        let mut budget = Budget::new(QueryLimits {
            memory: liberty_core::EvaluationMemory {
                output: 10 * Container::Array.element_bytes(),
                ..liberty_core::EvaluationMemory::DEFAULT
            },
            ..Limits::DEFAULT.query
        });
        assert!(budget.output(10).is_ok());
        assert!(matches!(
            budget.output(1),
            Err(Error::Limit(LimitExceeded::OutputBytes { .. }))
        ));
    }

    #[test]
    fn held_values_are_released_out_of_order() {
        let mut budget = Budget::new(limits(10, 3));
        assert!(budget.output(1).is_ok());
        let mark = budget.mark();
        assert!(budget.output(2).is_ok());
        let held = budget.held_since(mark);
        budget.release_held(held);
        assert!(budget.output(2).is_ok());
        assert!(budget.output(1).is_err());
    }

    #[test]
    fn resuming_keeps_the_steps_and_bytes_compiling_charged() {
        let limits = QueryLimits {
            max_steps: 10,
            memory: liberty_core::EvaluationMemory {
                output: 2 * Container::Array.element_bytes(),
                ..liberty_core::EvaluationMemory::DEFAULT
            },
            ..Limits::DEFAULT.query
        };
        let mut compiled = Budget::new(limits);
        assert!(compiled.steps_by(9, None).is_ok());
        assert!(compiled.output(2).is_ok());
        let mut budget = Budget::resume(limits, compiled.mark()).unwrap_or_else(|e| panic!("{e}"));
        assert!(budget.tick(None).is_ok());
        assert!(budget.tick(None).is_err());
        assert!(matches!(
            budget.output(1),
            Err(Error::Limit(LimitExceeded::OutputBytes { .. }))
        ));
    }

    /// Compiling folds under its own limits; an evaluation under smaller
    /// ones fails at once rather than when something first checks them
    /// (a shared reuse charging no output did, where the unshared run
    /// never checked).
    #[test]
    fn resuming_over_a_limit_fails() {
        let mut compiled = Budget::new(Limits::DEFAULT.query);
        assert!(compiled.steps_by(3, None).is_ok());
        assert!(compiled.output(2).is_ok());
        let bytes = QueryLimits {
            memory: liberty_core::EvaluationMemory {
                output: 2 * Container::Array.element_bytes() - 1,
                ..liberty_core::EvaluationMemory::DEFAULT
            },
            ..Limits::DEFAULT.query
        };
        assert!(matches!(
            Budget::resume(bytes, compiled.mark()),
            Err(Error::Limit(LimitExceeded::OutputBytes { .. }))
        ));
        assert!(matches!(
            Budget::resume(limits(2, 10), compiled.mark()),
            Err(Error::Limit(LimitExceeded::Steps { limit: 2 }))
        ));
        assert!(Budget::resume(limits(3, 0), compiled.mark()).is_ok());
    }

    #[test]
    fn work_costs_a_step_per_units_and_carries_the_rest() {
        let mut budget = Budget::new(limits(2, 10));
        assert!(budget.work(UNITS_PER_STEP - 1, None).is_ok());
        assert_eq!(budget.steps(), 0);
        assert!(budget.work(1, None).is_ok());
        assert_eq!(budget.steps(), 1);
        assert!(budget.work(UNITS_PER_STEP, None).is_ok());
        assert!(matches!(
            budget.work(UNITS_PER_STEP, None),
            Err(Error::Limit(LimitExceeded::Steps { limit: 2 }))
        ));
    }

    #[test]
    fn deadline_is_polled_periodically() {
        let flag = Flag(AtomicBool::new(true));
        let mut budget = Budget::new(Limits::DEFAULT.query);
        for _ in 1..super::DEADLINE_POLL_INTERVAL {
            assert!(budget.tick(Some(&flag)).is_ok());
        }
        assert!(matches!(
            budget.tick(Some(&flag)),
            Err(Error::Limit(LimitExceeded::Deadline))
        ));
    }
}
