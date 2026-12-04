//! The evaluator's state: the source and context it reads, the budget it
//! charges, and the caches and indexes one evaluation builds. Its dispatch
//! over every node kind is `eval::dispatch`; streaming is `eval::stream`.

use super::join::Join;
use super::nodes::deref::Prefetched;
use super::nodes::operator::member::Members;
use super::nodes::operator::operand::AttributeHints;
use super::reuse::Slots;
use super::scope::Frame;
use super::{BoundParams, Budget, EvalContext, Scope};
use crate::ir::Node;
use crate::semantics::{MatchPattern, MatchRules};
use crate::source::DocumentSource;
use crate::value::{Container, Value};
use crate::{Error, EvalReport};

/// Evaluates IR nodes against one source and context.
pub(crate) struct Evaluator<'s, S: DocumentSource + ?Sized> {
    source: &'s S,
    cx: &'s EvalContext,
    params: &'s BoundParams,
    budget: Budget,
    /// Values of `Shared` nodes built so far (`eval::reuse`).
    slots: Slots,
    /// Cells and indexes of correlated subqueries (`eval::join`).
    join: Join,
    /// The hashed arrays of `in` and `references` (`nodes::operator::member`).
    members: Members,
    hints: AttributeHints,
    /// Documents a map fetched for its `->`s (`nodes::deref`).
    prefetched: Prefetched,
}

impl<'s, S: DocumentSource + ?Sized> Evaluator<'s, S> {
    pub(crate) fn new(source: &'s S, cx: &'s EvalContext) -> Self {
        Self::with_budget(source, cx, Budget::new(cx.limits))
    }

    /// An evaluator that goes on charging `budget` (binding's folds: what
    /// they built is held by the tree this evaluator runs).
    pub(crate) fn with_budget(source: &'s S, cx: &'s EvalContext, budget: Budget) -> Self {
        Self::with_params(source, cx, budget, BoundParams::empty())
    }

    /// An evaluator reading directly bound parameters from `params` without
    /// cloning the shared IR tree (`groq/bind-clones-ir`).
    pub(crate) fn with_params(
        source: &'s S,
        cx: &'s EvalContext,
        budget: Budget,
        params: &'s BoundParams,
    ) -> Self {
        Self {
            source,
            cx,
            params,
            budget,
            slots: Slots::new(cx.limits.memory.cache),
            join: Join::new(cx.limits.memory.join),
            members: Members::default(),
            hints: AttributeHints::default(),
            prefetched: Prefetched::default(),
        }
    }

    pub(crate) fn params(&self) -> &'s BoundParams {
        self.params
    }

    pub(crate) fn param(&self, slot: usize) -> Option<&'s Value> {
        self.params.get(slot)
    }

    pub(crate) fn param_match(
        &self,
        pattern: &Node,
        rules: MatchRules,
    ) -> Option<&'s MatchPattern> {
        self.params.node_match(pattern, rules)
    }

    /// The budget, with everything charged so far.
    pub(crate) fn into_budget(self) -> Budget {
        self.budget
    }

    pub(crate) fn source(&self) -> &'s S {
        self.source
    }

    pub(crate) fn context(&self) -> &'s EvalContext {
        self.cx
    }

    pub(crate) fn prefetched(&self) -> &Prefetched {
        &self.prefetched
    }

    pub(crate) fn prefetched_mut(&mut self) -> &mut Prefetched {
        &mut self.prefetched
    }

    /// One evaluation step against the budget and deadline.
    pub(crate) fn tick(&mut self) -> Result<(), Error> {
        self.budget.tick(self.cx.deadline.as_deref())
    }

    /// `count` values materialised into a result, as array elements.
    pub(crate) fn output(&mut self, count: usize) -> Result<(), Error> {
        self.budget.output(count)
    }

    /// `count` attributes materialised into a result object.
    pub(crate) fn attributes(&mut self, count: usize) -> Result<(), Error> {
        self.budget.output_in(Container::Object, count as u64)
    }

    /// A `container` about to be built (its bytes with no elements).
    pub(crate) fn container(&mut self, container: Container) -> Result<(), Error> {
        self.budget.container(container)
    }

    /// A fresh filter-evaluation frame for `NodeKind::Invariant` cell caching.
    pub(crate) fn next_frame(&mut self) -> Frame {
        self.join.next_frame()
    }

    pub(super) fn budget(&mut self) -> &mut Budget {
        &mut self.budget
    }

    pub(super) fn slots(&mut self) -> &mut Slots {
        &mut self.slots
    }

    pub(super) fn join(&mut self) -> &mut Join {
        &mut self.join
    }

    pub(super) fn members(&mut self) -> &mut Members {
        &mut self.members
    }

    pub(super) fn hints(&mut self) -> &mut AttributeHints {
        &mut self.hints
    }

    /// Whether `node` is exactly `true` in `scope` (a filter predicate, a
    /// `select()` or conditional-splat condition, a `score()` predicate).
    /// The value is only tested and dropped, so what it materialised is
    /// released from the output count; its steps still count.
    pub(crate) fn condition(&mut self, node: &Node, scope: &Scope<'_>) -> Result<bool, Error> {
        self.inspect(node, scope, |value| *value == Value::Bool(true))
    }

    /// What `read` makes of `node`'s value in `scope`; the value is then
    /// dropped, and what it materialised released, as by [`condition`].
    ///
    /// [`condition`]: Self::condition
    pub(crate) fn inspect<T>(
        &mut self,
        node: &Node,
        scope: &Scope<'_>,
        read: impl FnOnce(&Value) -> T,
    ) -> Result<T, Error> {
        let mark = self.budget.mark();
        let read = read(&self.eval(node, scope)?);
        self.budget.release(mark);
        Ok(read)
    }

    #[cfg(test)]
    pub(crate) fn steps(&self) -> u64 {
        self.budget.steps()
    }

    /// What this evaluation has spent so far ([`EvalReport`]).
    pub(crate) fn report(&self) -> EvalReport {
        EvalReport {
            steps: self.budget.steps(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Budget, EvalContext, Evaluator};
    use crate::ir::NodeKind;
    use crate::lower::bind;
    use crate::parse;
    use crate::source::MemorySource;
    use crate::value::DateTime;

    #[test]
    fn param_match_returns_precompiled_pattern_for_match_slot() {
        let query = parse("title match $q").unwrap();
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params.insert("q".into(), json!("hello*"));
        let mut budget = Budget::new(cx.limits);
        let bound = bind(query.ir(), &cx, &mut budget).unwrap();
        let NodeKind::Match { pattern, rules, .. } = &bound.ir.root.kind else {
            panic!("expected Match node, got {:?}", bound.ir.root.kind);
        };
        let source = MemorySource::new(Vec::new());
        let ev = Evaluator::with_params(&source, &cx, budget, &bound.params);
        assert!(
            ev.param_match(pattern, *rules).is_some(),
            "match param slot must resolve to its precompiled MatchPattern"
        );
    }
}
