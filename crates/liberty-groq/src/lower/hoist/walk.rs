//! Where each child of a node is evaluated: how many scopes below its
//! parent's, whether it runs per element, whether it sits on a
//! `Map`/`FlatMap` body's chain, and whether in a filter predicate's
//! scope. The one place that knows which constructs open scopes (filters,
//! projections, `order`/`score` arguments, `diff::` selector predicates);
//! custom functions are inlined before this runs, so their bodies are
//! ordinary nodes.

use std::convert::Infallible;

use crate::ir::{Node, NodeKind, ObjectItem, Probe, Selector, node_kinds};
use crate::pipe::{PipeArg, PipeFunc};

/// Where a node sits relative to a `Map`/`FlatMap` body's traversal chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Position {
    /// Off any chain: `@` is the scope.
    #[default]
    Plain,
    /// On the traversal chain of a body: a root `@` is the element.
    Chain,
    /// The body itself (on its chain): the element it reads is its parent's.
    Body,
}

/// Where a node sits.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Context {
    /// Evaluated once per element of some enclosing traversal.
    pub(super) per_element: bool,
    pub(super) position: Position,
    /// Scope levels between the node and its parent (0: the same scope).
    pub(super) depth: u32,
    /// Inside a subtree with its own evaluation rules: nothing is shared.
    pub(super) frozen: bool,
    /// Evaluated in the scope of a filter predicate (its root, or a child
    /// evaluated in the same scope): where `Invariant` cells are keyed by
    /// the filter evaluation (`eval::join`).
    pub(super) predicate: bool,
}

impl Context {
    /// The context of a child evaluated in the same scope, off any chain.
    pub(super) fn same(self) -> Self {
        Self {
            position: Position::Plain,
            depth: 0,
            ..self
        }
    }

    /// The context of the base of a traversal link: on the chain if `self` is.
    pub(super) fn link(self) -> Self {
        Self {
            position: if self.position == Position::Plain {
                Position::Plain
            } else {
                Position::Chain
            },
            ..self.same()
        }
    }

    /// The context of a child evaluated per element `levels` scopes below.
    pub(super) fn nested(self, levels: u32) -> Self {
        Self {
            per_element: true,
            depth: levels,
            predicate: false,
            ..self.same()
        }
    }

    /// The context of a filter's predicate: per element, one scope below.
    pub(super) fn predicate(self) -> Self {
        Self {
            predicate: true,
            ..self.nested(1)
        }
    }

    /// The context of a child in the same scope that is not evaluated as
    /// part of it (a `$p` bracket's deferred chain, resolved by `bind`).
    fn detached(self) -> Self {
        Self {
            predicate: false,
            ..self.same()
        }
    }

    /// The context of a `Map`/`FlatMap` body.
    pub(super) fn body(self) -> Self {
        Self {
            per_element: true,
            position: Position::Body,
            ..self.same()
        }
    }

    pub(super) fn frozen(self) -> Self {
        Self {
            frozen: true,
            ..self
        }
    }
}

/// The callback [`for_each_child`] hands each child and its context to.
type Visit<'f> = &'f mut dyn FnMut(&mut Node, Context);

/// Calls `f` on every child of `node` with the context it is evaluated in,
/// always in the same order.
pub(super) fn for_each_child(node: &mut Node, cx: Context, f: Visit<'_>) {
    let generic = match &mut node.kind {
        NodeKind::Const(_)
        | NodeKind::Param(_)
        | NodeKind::This
        | NodeKind::Parent(_)
        | NodeKind::Everything
        | NodeKind::Context(_)
        | NodeKind::Shared { .. } => false,
        // Transparent: the node is evaluated where (and in the scope) the cell is.
        NodeKind::Invariant { node, .. } => {
            f(node, Context { depth: 0, ..cx });
            false
        }
        NodeKind::Indexed { probe, .. } => probe_conjuncts(probe, cx, f),
        NodeKind::Selector(selector) => selector_predicates(selector, cx, f),
        NodeKind::AttributeAccess { base, .. }
        | NodeKind::ElementAccess { base, .. }
        | NodeKind::Slice { base, .. }
        | NodeKind::ArrayCoerce(base)
        | NodeKind::Deref { base } => {
            f(base, cx.link());
            false
        }
        NodeKind::Filter { base, predicate } => {
            f(base, cx.link());
            f(predicate, cx.predicate());
            false
        }
        NodeKind::ParamBracket { base, index } => param_bracket(base, index, cx, f),
        NodeKind::Projection { base, object, .. } => projection(base, object, cx, f),
        NodeKind::Map { base, body, .. } | NodeKind::FlatMap { base, body } => {
            f(base, cx.link());
            f(body, cx.body());
            false
        }
        NodeKind::Pipe { base, func, args } => pipe(base, *func, args, cx, f),
        node_kinds!(operators, NodeKind::Call { .. }, NodeKind::Tuple(_)) => true,
    };
    if generic {
        let Ok(()) = node.try_for_each_child_mut::<Infallible>(&mut |child| {
            f(child, cx.same());
            Ok(())
        });
    }
}

// Each helper below visits the children of one scope-opening construct and
// returns `false`: none of its children is left for the generic walk.

/// An indexed join: each conjunct of its probe is part of the filter's predicate.
fn probe_conjuncts(probe: &mut Probe, cx: Context, f: Visit<'_>) -> bool {
    for conjunct in &mut probe.conjuncts {
        f(conjunct, cx.predicate());
    }
    false
}

/// A `diff::` selector: each predicate runs per element, as deep as it says.
fn selector_predicates(selector: &mut Selector, cx: Context, f: Visit<'_>) -> bool {
    let Ok(()) = selector.try_for_each_predicate_mut::<Infallible>(&mut |predicate, depth| {
        f(predicate, cx.nested(depth.levels()));
        Ok(())
    });
    false
}

/// Before `bind`, the index is either a parameter expression or a chain
/// deferred behind a `$p` bracket (`lower::deferred::defer`): both run in
/// the bracket's own scope. The chain's root `@` stands for the base's
/// value; counting it as reading the scope is conservative (the bracket is
/// then never shared as a whole).
fn param_bracket(base: &mut Node, index: &mut Node, cx: Context, f: Visit<'_>) -> bool {
    f(base, cx.link());
    f(index, cx.detached());
    false
}

/// `base{…}`: every item of the object runs one scope below, per element.
fn projection(base: &mut Node, object: &mut [ObjectItem], cx: Context, f: Visit<'_>) -> bool {
    f(base, cx.link());
    for item in object.iter_mut() {
        let Ok(()) = item.try_for_each_node_mut::<Infallible>(&mut |child| {
            f(child, cx.nested(1));
            Ok(())
        });
    }
    false
}

/// `base | func(args)`: `order` and `score` arguments run per element, one
/// scope below; `score` arguments have their own evaluation rules (frozen).
fn pipe(base: &mut Node, func: PipeFunc, args: &mut [PipeArg], cx: Context, f: Visit<'_>) -> bool {
    f(base, cx.same());
    let arg_cx = match func {
        PipeFunc::Order(_) => cx.nested(1),
        PipeFunc::Score => cx.nested(1).frozen(),
    };
    for arg in args.iter_mut() {
        f(arg.node_mut(), arg_cx);
    }
    false
}
