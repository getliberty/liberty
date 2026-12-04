//! Entry point, scope chain, IR dispatch and bounded `NodeKind::Shared` caching.

use super::{object, pipe, traverse};
use crate::eval::{BoundParams, Budget, EvalContext, Evaluator, Scope, held_bytes};
use crate::functions::GlobalFunc;
use crate::ir::{Func, Ir, Node, NodeKind, node_kinds};
use crate::pipe::PipeFunc;
use crate::source::DocumentSource;
use crate::source_map::json_path::build_source_map;
use crate::source_map::model::{Provenance, SourceMap, SourceMapMode, Tracked};
use crate::value::Value;
use crate::{Error, EvalReport};

/// Borrowed scope chain carrying both the normal [`Scope`] (for delegating
/// predicates and pure expressions to [`Evaluator`]) and each scope's
/// [`Provenance`]. Nesting allocates nothing (`O(1)`).
#[derive(Clone, Copy)]
pub(super) struct TrackedScope<'p> {
    pub(super) eval: Scope<'p>,
    pub(super) prov: &'p Provenance,
    parent: Option<&'p TrackedScope<'p>>,
}

impl<'p> TrackedScope<'p> {
    pub(super) const fn root(this: &'p Value, prov: &'p Provenance) -> Self {
        Self {
            eval: Scope::root(this),
            prov,
            parent: None,
        }
    }

    pub(super) fn nested<'c>(&'c self, this: &'c Value, prov: &'c Provenance) -> TrackedScope<'c> {
        TrackedScope {
            eval: self.eval.nested(this),
            prov,
            parent: Some(self),
        }
    }

    pub(super) fn ancestor(&self, n: u32) -> Option<&TrackedScope<'p>> {
        let mut scope = self;
        for _ in 0..n {
            scope = scope.parent?;
        }
        Some(scope)
    }

    pub(super) const fn as_root(&'p self) -> Root<'p> {
        Root {
            this: self.eval.this,
            prov: self.prov,
            scope: self,
        }
    }
}

/// Borrowed traversal root `(this, prov, scope)` passed across chain links and
/// streaming pipelines without repeating 3 parameters (`O(1)` copy).
#[derive(Clone, Copy)]
pub(super) struct Root<'a> {
    pub(super) this: &'a Value,
    pub(super) prov: &'a Provenance,
    pub(super) scope: &'a TrackedScope<'a>,
}

impl<'a> Root<'a> {
    /// The root of a chain evaluated per element: `item` in `scope`.
    pub(super) const fn of(item: &'a Tracked, scope: &'a TrackedScope<'a>) -> Self {
        Self {
            this: &item.value,
            prov: &item.prov,
            scope,
        }
    }
}

/// Cache state for one `NodeKind::Shared` slot, gated on `QueryLimits::memory.cache`.
#[derive(Clone, Default)]
enum SharedSlot {
    #[default]
    Empty,
    Evaluated {
        tracked: Tracked,
        size: u64,
        steps: u64,
    },
    Unshared,
}

/// Source-map state held alongside [`Evaluator`]. Keeps bounded shared-subquery
/// provenance slots separate from `ev` so streaming pipelines can borrow both.
#[derive(Default)]
pub(super) struct SourceMapState {
    shared: Vec<SharedSlot>,
}

/// Runs `ir` with provenance tracking and builds its [`SourceMap`].
pub(crate) fn run<S: DocumentSource + ?Sized>(
    ir: &Ir,
    params: &BoundParams,
    source: &S,
    cx: &EvalContext,
    budget: Budget,
    mode: SourceMapMode,
) -> Result<(Value, SourceMap, EvalReport), Error> {
    let mut ev = Evaluator::with_params(source, cx, budget, params);
    let mut state = SourceMapState::default();
    let root_prov = Provenance::None;
    let scope = TrackedScope::root(&Value::Null, &root_prov);
    let tracked = eval(&mut ev, &mut state, &ir.root, &scope)?;
    let map = build_source_map(&mut ev, &tracked.value, &tracked.prov, mode)?;
    Ok((tracked.value, map, ev.report()))
}

/// Evaluates `node` with provenance in `scope`.
pub(super) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    match &node.kind {
        NodeKind::Everything | NodeKind::Indexed { .. } => eval_document_array(ev, node, scope),
        NodeKind::Pipe { base, func, args } => {
            pipe::eval_pipe(ev, state, node, base, *func, args, scope)
        }
        NodeKind::Shared { slot, node } => eval_shared(ev, state, *slot, node, scope),
        NodeKind::Invariant { node, .. } => eval(ev, state, node, scope),
        node_kinds!(
            NodeKind::This,
            NodeKind::Parent(_),
            NodeKind::Array(_),
            NodeKind::Object(_),
            NodeKind::Call {
                func: Func::Global(GlobalFunc::Coalesce),
                ..
            },
            NodeKind::Select { .. },
            steps,
            NodeKind::Deref { .. },
        ) => eval_tracked(ev, state, node, scope),
        NodeKind::Const(_)
        | NodeKind::Param(_)
        | NodeKind::ParamBracket { .. }
        | NodeKind::Context(_)
        | NodeKind::Unary(..)
        | NodeKind::Not(_)
        | NodeKind::Binary(..)
        | NodeKind::And(..)
        | NodeKind::Or(..)
        | NodeKind::InRange { .. }
        | NodeKind::Match { .. }
        | NodeKind::Call { .. }
        | NodeKind::Selector(_)
        | NodeKind::Tuple(_) => Ok(Tracked::untracked(ev.eval(node, &scope.eval)?)),
    }
}

fn eval_tracked<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    ev.tick()?;
    match &node.kind {
        NodeKind::This => Ok(Tracked::new(scope.eval.this.clone(), scope.prov.clone())),
        NodeKind::Parent(n) => Ok(scope.ancestor(*n).map_or_else(
            || Tracked::untracked(Value::Null),
            |ancestor| Tracked::new(ancestor.eval.this.clone(), ancestor.prov.clone()),
        )),
        NodeKind::Array(items) => object::array(ev, state, items, scope),
        NodeKind::Object(items) => object::object(ev, state, items, scope),
        NodeKind::Call { args, .. } => eval_coalesce(ev, state, args, scope),
        NodeKind::Select {
            alternatives,
            fallback,
        } => eval_select(ev, state, alternatives, fallback.as_deref(), scope),
        _ => traverse::eval(ev, state, node, scope),
    }
}

/// Evaluates a node known to yield an array of top-level source documents
/// (`*`, `*[pred]`, `*[pred] | order(...)`, etc.) through the normal evaluator
/// so pushdown and streaming still run at full speed. `O(N)`.
pub(super) fn eval_document_array<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    let value = ev.eval(node, &scope.eval)?;
    let prov = match &value {
        Value::Array(items) => Provenance::Array(items.iter().map(Provenance::from_doc).collect()),
        _ => Provenance::None,
    };
    Ok(Tracked::new(value, prov))
}

fn eval_coalesce<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    args: &[Node],
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    for arg in args {
        let mark = ev.mark();
        let tracked = eval(ev, state, arg, scope)?;
        if !tracked.value.is_null() {
            return Ok(tracked);
        }
        ev.release(mark);
    }
    Ok(Tracked::untracked(Value::Null))
}

fn eval_select<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    alternatives: &[(Node, Node)],
    fallback: Option<&Node>,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    for (cond, value) in alternatives {
        if ev.condition(cond, &scope.eval)? {
            return eval(ev, state, value, scope);
        }
    }
    fallback.map_or_else(
        || Ok(Tracked::untracked(Value::Null)),
        |node| eval(ev, state, node, scope),
    )
}

/// Evaluates `NodeKind::Shared`, gating caching on `QueryLimits::memory.cache`
/// and charging every reuse via `eval::reuse::charge_reuse` (`O(1)` on hit).
fn eval_shared<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    slot: usize,
    node: &Node,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    let current = state.shared.get(slot).cloned().unwrap_or_default();
    match current {
        SharedSlot::Evaluated {
            tracked,
            size,
            steps,
        } => {
            ev.charge_reuse(&tracked.value, size, steps)?;
            Ok(tracked)
        }
        SharedSlot::Unshared => eval(ev, state, node, scope),
        SharedSlot::Empty => {
            let mark = ev.mark();
            let tracked = eval(ev, state, node, scope)?;
            let size = ev.outputs_since(mark);
            let steps = ev.steps_since(mark);
            let held = held_bytes(&tracked.value, size, ev.bytes_since(mark));
            let built = if ev.reserve_cache(held) {
                SharedSlot::Evaluated {
                    tracked: tracked.clone(),
                    size,
                    steps,
                }
            } else {
                SharedSlot::Unshared
            };
            if state.shared.len() <= slot {
                state.shared.resize(slot + 1, SharedSlot::Empty);
            }
            state.shared[slot] = built;
            Ok(tracked)
        }
    }
}

/// Whether `node` yields raw top-level documents directly from the document
/// source without mutating their attributes (never matches `PipeFunc::Score`).
pub(super) fn is_document_stream(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Everything | NodeKind::Indexed { .. } => true,
        NodeKind::Filter { base, .. }
        | NodeKind::Slice { base, .. }
        | NodeKind::ArrayCoerce(base)
        | NodeKind::Pipe {
            base,
            func: PipeFunc::Order(_),
            ..
        } => is_document_stream(base),
        _ => false,
    }
}
