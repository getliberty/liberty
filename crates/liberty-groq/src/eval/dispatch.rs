//! The tree-walking evaluation: one `match` over every [`NodeKind`],
//! dispatching each family to `eval::nodes`.

use super::join;
use super::nodes::deref;
use super::nodes::{object, operator, traverse};
use super::reuse;
use super::{Evaluator, Scope};
use crate::functions::{self, Call, Prepared};
use crate::ir::{ContextKey, Func, Node, NodeKind, node_kinds};
use crate::pipe;
use crate::semantics::{LogicOp, Operator, UnaryOp, unary};
use crate::source::DocumentSource;
use crate::value::Value;
use crate::{Error, Invariant, RuntimeKind};

impl<S: DocumentSource + ?Sized> Evaluator<'_, S> {
    pub(crate) fn eval(&mut self, node: &Node, scope: &Scope<'_>) -> Result<Value, Error> {
        if takes_step(&node.kind) {
            self.tick()?;
        }
        match &node.kind {
            NodeKind::Const(value) => Ok(value.clone()),
            NodeKind::Param(slot) => self
                .param(*slot)
                .cloned()
                .ok_or_else(|| Error::internal(Invariant::UnboundParameter, node.span)),
            NodeKind::ParamBracket { .. } => {
                Err(Error::internal(Invariant::UnboundParameter, node.span))
            }
            NodeKind::This => Ok(scope.this.clone()),
            NodeKind::Parent(n) => Ok(scope.ancestor(*n).map_or(Value::Null, |s| s.this.clone())),
            NodeKind::Everything => self.collect(node, scope),
            NodeKind::Context(key) => Ok(self.context_value(*key)),
            NodeKind::Array(items) => object::array(self, items, scope),
            NodeKind::Object(items) => object::object(self, items, scope),
            NodeKind::Unary(op, operand) => self.unary(*op, operand, scope),
            NodeKind::Not(operand) => self.unary(UnaryOp::Not, operand, scope),
            NodeKind::Binary(op, left, right) => self.binary(*op, left, right, scope),
            NodeKind::And(left, right) => operator::logic(self, LogicOp::And, left, right, scope),
            NodeKind::Or(left, right) => operator::logic(self, LogicOp::Or, left, right, scope),
            NodeKind::InRange { base, lo, hi, end } => {
                self.reduce(|ev| operator::range(ev, (base, lo, hi), *end, scope))
            }
            NodeKind::Match {
                text,
                pattern,
                compiled,
                rules,
            } => self.reduce(|ev| {
                operator::text_match(ev, text, pattern, compiled.as_ref(), *rules, scope)
            }),
            NodeKind::Call {
                func,
                args,
                prepared,
            } => self.call(node, (*func, args, prepared.as_deref()), scope),
            NodeKind::Select {
                alternatives,
                fallback,
            } => self.select(alternatives, fallback.as_deref(), scope),
            NodeKind::Pipe { base, func, args } => {
                pipe::call(self, base, *func, args, scope, node.span)
            }
            node_kinds!(steps, NodeKind::Indexed { .. }) => traverse::eval(self, node, scope),
            NodeKind::Deref { base } => deref::eval(self, base, scope),
            NodeKind::Selector(_) => Err(Error::internal(Invariant::SelectorAsValue, node.span)),
            NodeKind::Tuple(_) => Err(tuple_value(node)),
            NodeKind::Shared { slot, node } => reuse::eval(self, *slot, node, scope),
            NodeKind::Invariant { slot, node } => join::invariant(self, *slot, node, scope),
        }
    }

    /// `before()` / `after()`: the document version the context holds, or
    /// null.
    fn context_value(&self, key: ContextKey) -> Value {
        let version = match key {
            ContextKey::Before => &self.context().before,
            ContextKey::After => &self.context().after,
        };
        version.clone().unwrap_or(Value::Null)
    }

    /// A unary operator applied to the value of `operand`.
    fn unary(&mut self, op: UnaryOp, operand: &Node, scope: &Scope<'_>) -> Result<Value, Error> {
        self.reduce(|ev| Ok(unary(op, &ev.eval(operand, scope)?)))
    }

    /// A binary operator applied to the values of `left` and `right`.
    fn binary(
        &mut self,
        op: Operator,
        left: &Node,
        right: &Node,
        scope: &Scope<'_>,
    ) -> Result<Value, Error> {
        self.reduce(|ev| operator::binary(ev, op, left, right, scope))
    }

    /// The call `node` of a function with its arguments and what lowering
    /// prepared from them.
    fn call(
        &mut self,
        node: &Node,
        (func, args, prepared): (Func, &[Node], Option<&Prepared>),
        scope: &Scope<'_>,
    ) -> Result<Value, Error> {
        self.reduce(|ev| {
            let call = Call {
                args,
                prepared,
                scope,
                span: node.span,
            };
            functions::call(func, &call, ev)
        })
    }

    /// Evaluates a node computed from its operands: a scalar result holds
    /// none of their values, so what they materialised is released; text
    /// keeps the bytes of itself it built.
    pub(crate) fn reduce(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        let mark = self.budget().mark();
        let value = f(self)?;
        if !matches!(value, Value::Array(_) | Value::Object(_)) {
            let kept = if let Value::String(text) = &value {
                text.len() as u64
            } else {
                0
            };
            self.budget().release_keeping(mark, kept);
        }
        Ok(value)
    }

    /// The first alternative whose condition is `true`, else the fallback,
    /// else null (groq-js `Select`).
    fn select(
        &mut self,
        alternatives: &[(Node, Node)],
        fallback: Option<&Node>,
        scope: &Scope<'_>,
    ) -> Result<Value, Error> {
        for (cond, value) in alternatives {
            if self.condition(cond, scope)? {
                return self.eval(value, scope);
            }
        }
        fallback.map_or(Ok(Value::Null), |node| self.eval(node, scope))
    }
}

/// A tuple evaluated as a value, the node `tuple`: selector syntax outside
/// a selector fails only when evaluated (groq-js `evaluate.ts:647-649`).
fn tuple_value(tuple: &Node) -> Error {
    Error::Runtime {
        kind: RuntimeKind::TupleValue,
        span: tuple.span.into(),
    }
}

/// Whether evaluating a node of `kind` takes a step: a `Shared` or
/// `Invariant` node takes none, since without sharing it does not exist.
fn takes_step(kind: &NodeKind) -> bool {
    !matches!(kind, NodeKind::Shared { .. } | NodeKind::Invariant { .. })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Evaluator;
    use crate::eval::{Budget, EvalContext, Scope};
    use crate::lower::bind;
    use crate::source::MemorySource;
    use crate::value::{DateTime, Value};
    use crate::{Error, parse};

    fn documents(n: usize) -> MemorySource {
        MemorySource::new(
            (0..n)
                .map(|i| Value::from(json!({"_id": format!("d{i}")})))
                .collect(),
        )
    }

    /// Evaluates `query` with `$flag` bound; returns the result and the steps.
    fn run(query: &str, flag: bool, source: &MemorySource) -> (Result<Value, Error>, u64) {
        let query = parse(query).unwrap_or_else(|e| panic!("{e}"));
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params.insert("flag".into(), json!(flag));
        let mut budget = Budget::new(cx.limits);
        let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
        let mut evaluator = Evaluator::with_params(source, &cx, budget, &bound.params);
        let result = evaluator.eval(&bound.ir.root, &Scope::root(&Value::Null));
        (result, evaluator.steps())
    }

    #[test]
    fn and_or_skip_the_right_side_when_the_left_decides() {
        let source = documents(100);
        let (value, steps) = run("$flag && [...*] == []", false, &source);
        assert_eq!(value.ok(), Some(Value::Bool(false)));
        assert!(steps < 5, "evaluated the right side: {steps} steps");
        let (value, steps) = run("$flag && [...*] == []", true, &source);
        assert_eq!(value.ok(), Some(Value::Bool(false)));
        assert!(steps > 100, "the right side scans every document: {steps}");
        let (value, steps) = run("$flag || [...*] == []", true, &source);
        assert_eq!(value.ok(), Some(Value::Bool(true)));
        assert!(steps < 5);
    }

    #[test]
    fn everything_streams_the_source() {
        let (value, _) = run("[$flag, ...*]", true, &documents(2));
        assert_eq!(
            value.ok().map(|v| v.to_json()),
            Some(json!([true, {"_id": "d0"}, {"_id": "d1"}]))
        );
    }
}
