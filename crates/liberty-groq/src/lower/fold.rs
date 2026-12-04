//! Constant folding: a node whose children are all constants and whose
//! operation is pure is replaced by its value, computed by the real
//! evaluator over an empty source (one source of semantics). A fold that
//! fails leaves the node as it is, so the error surfaces at evaluation.
//!
//! Also compiles `match` patterns once their pattern is constant, and lets
//! calls prepare their constant arguments (`functions::prepare`).
//!
//! Every fold of one pass is charged to one evaluation budget ([`Folding`]):
//! what folding builds stays in the tree, so the pass as a whole, not each
//! fold alone, must stay within the limits (SEC-1: `$p + $p + …` folded at
//! bind time would otherwise build any amount of text). Compiling a query
//! is one pass under the caller's limits and deadline (`parse_in`), and its
//! charges carry into every evaluation of the query (`Query`); binding is
//! one more pass on the evaluation's own budget. A fold over the budget
//! fails like any other: what it built is released (its steps stay spent)
//! and its node is left to evaluation, which charges it again.

use std::convert::Infallible;
use std::sync::Arc;

use liberty_core::{Limits, QueryLimits};

use crate::eval::{Budget, Deadline, EvalContext, Evaluator, Scope};
use crate::functions;
use crate::ir::{Node, NodeKind, node_kinds, spec};
use crate::pipe::{PipeFunc, Scored, scored_mut};
use crate::semantics::MatchPattern;
use crate::source::MemorySource;
use crate::value::{DateTime, Value};

/// Folds `node`, a restricted constant (literals and arithmetic only, the
/// selector index groq-js classifies), in place.
///
/// It runs on a pass of its own, not the request's budget, because the
/// query text bounds it: a restricted constant has no parameters, calls,
/// arrays or iteration (`lower/selector.rs` `restricted_constant`), so it
/// evaluates each node once (steps ≤ nodes, at most `GroqGrammar::MAX_TREE_HEIGHT`
/// deep), and the only value it builds, a `+` of string literals, is no
/// longer than the literals it joins. That is linear in the text, which
/// the request body limit bounds, like the parse before it; the pass's
/// own default step and byte limits still apply.
pub(crate) fn fold_literal(node: &mut Node) {
    Folding::new(Limits::DEFAULT.query, None).start().fold(node);
}

/// What folding evaluates with: an empty source and a context under the
/// evaluation's limits and deadline.
pub(crate) struct Folding {
    source: MemorySource,
    cx: EvalContext,
}

impl Folding {
    pub(crate) fn new(limits: QueryLimits, deadline: Option<Arc<dyn Deadline>>) -> Self {
        // `now` is never read: impure functions (`now()`, …) are not folded.
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits = limits;
        cx.deadline = deadline;
        Self {
            source: MemorySource::default(),
            cx,
        }
    }

    /// A pass on a budget of its own, under these limits.
    pub(crate) fn start(&self) -> FoldPass<'_> {
        self.pass(Budget::new(self.cx.limits))
    }

    /// A pass whose folds are all charged to `budget`.
    pub(crate) fn pass(&self, budget: Budget) -> FoldPass<'_> {
        FoldPass(Evaluator::with_budget(&self.source, &self.cx, budget))
    }
}

/// One folding pass ([`Folding::pass`]).
pub(crate) struct FoldPass<'f>(Evaluator<'f, MemorySource>);

impl FoldPass<'_> {
    /// Folds `node` bottom-up in place.
    pub(crate) fn fold(&mut self, node: &mut Node) {
        fold_with(node, &mut self.0);
    }

    /// The budget, with what the pass charged.
    pub(crate) fn finish(self) -> Budget {
        self.0.into_budget()
    }
}

fn fold_with(node: &mut Node, ev: &mut Evaluator<'_, MemorySource>) {
    if let NodeKind::Pipe {
        base,
        func: PipeFunc::Score,
        args,
    } = &mut node.kind
    {
        fold_with(base, ev);
        for arg in args.iter_mut() {
            fold_scored(arg.node_mut(), ev);
        }
        return;
    }
    // The closure never fails: `Infallible` makes that a type fact.
    let Ok(()) = node.try_for_each_child_mut::<Infallible>(&mut |child| {
        fold_with(child, ev);
        Ok(())
    });
    compile_match(node);
    if foldable(node) {
        let mark = ev.mark();
        // A failed fold (a runtime error, a limit, the deadline) is left to
        // evaluation, which reports it; what it built was dropped with it.
        if let Ok(value) = ev.eval(node, &Scope::root(&Value::Null)) {
            node.kind = NodeKind::Const(value);
            return;
        }
        ev.release(mark);
    }
    prepare_call(node);
}

/// Lets a call that stays a call prepare its constant arguments once
/// ([`functions::prepare`]); recomputed after binding, when more arguments
/// may be constant.
fn prepare_call(node: &mut Node) {
    if let NodeKind::Call {
        func,
        args,
        prepared,
    } = &mut node.kind
    {
        *prepared = functions::prepare(*func, args).map(Arc::new);
    }
}

/// Folds a node in a scored position of `| score(…)`: a node `score()`
/// scores structurally (`&&`, `||`, `match`, `boost()`) is kept, since its
/// score is not its value (`true && true` scores 2); its evaluated parts
/// fold as usual.
fn fold_scored(node: &mut Node, ev: &mut Evaluator<'_, MemorySource>) {
    match scored_mut(node) {
        None => fold_with(node, ev),
        Some(Scored::And(left, right) | Scored::Or(left, right)) => {
            fold_scored(left, ev);
            fold_scored(right, ev);
        }
        Some(Scored::Boost { inner, amount }) => {
            fold_scored(inner, ev);
            fold_with(amount, ev);
        }
        Some(Scored::Match { text, pattern, .. }) => {
            fold_with(text, ev);
            fold_with(pattern, ev);
            compile_match(node);
        }
    }
}

/// Whether `node` computes a pure function of constant children.
fn foldable(node: &mut Node) -> bool {
    let pure = match &node.kind {
        NodeKind::Const(_)
        | NodeKind::Param(_)
        | NodeKind::This
        | NodeKind::Parent(_)
        | NodeKind::Everything
        | NodeKind::Context(_)
        | NodeKind::Deref { .. }
        | NodeKind::ParamBracket { .. }
        | NodeKind::Selector(_)
        | NodeKind::Tuple(_)
        | NodeKind::Shared { .. }
        | NodeKind::Invariant { .. }
        | NodeKind::Indexed { .. }
        | NodeKind::Pipe { .. } => false,
        NodeKind::Call { func, .. } => spec(*func).is_some_and(|spec| spec.pure),
        node_kinds!(operators, steps) => true,
    };
    pure && node.all_children(&|child| child.as_const().is_some())
}

fn compile_match(node: &mut Node) {
    if let NodeKind::Match {
        pattern,
        compiled: compiled @ None,
        rules,
        ..
    } = &mut node.kind
        && let Some(value) = pattern.as_const()
    {
        *compiled = MatchPattern::compile(value, *rules);
    }
}

#[cfg(test)]
mod tests {
    use crate::ParseOptions;
    use crate::ir::NodeKind;
    use crate::lower::expr::lowerer::lower_default as lower;
    use crate::syntax;
    use crate::value::Value;

    fn lowered(query: &str) -> NodeKind {
        let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        lower(&program, &ParseOptions::default())
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .root
            .kind
    }

    fn constant(query: &str) -> Option<serde_json::Value> {
        match lowered(query) {
            NodeKind::Const(value) => Some(value.to_json()),
            _ => None,
        }
    }

    #[test]
    fn folds_pure_constant_expressions() {
        assert_eq!(constant("1 + 2 * 3"), Some(serde_json::json!(7)));
        assert_eq!(
            constant("[1, ...[2, 3]]"),
            Some(serde_json::json!([1, 2, 3]))
        );
        assert_eq!(
            constant("{'a': 1 > 0}"),
            Some(serde_json::json!({"a": true}))
        );
        assert_eq!(constant("'abc' match 'ab*'"), Some(serde_json::json!(true)));
        assert_eq!(constant("2 in 1..3"), Some(serde_json::json!(true)));
        assert_eq!(constant("2 ** 1024"), Some(serde_json::Value::Null));
    }

    #[test]
    fn never_folds_scope_params_or_impure_calls() {
        assert_eq!(constant("@"), None);
        assert_eq!(constant("$p + 1"), None);
        assert_eq!(constant("now()"), None);
        assert_eq!(constant("identity()"), None);
        assert_eq!(constant("count(*)"), None);
    }

    #[test]
    fn compiles_constant_match_patterns() {
        let NodeKind::Match { compiled, .. } = lowered("$t match 'foo'") else {
            panic!("not a match node");
        };
        assert!(compiled.is_some());
        assert!(matches!(lowered("1"), NodeKind::Const(Value::Number(_))));
    }
}
