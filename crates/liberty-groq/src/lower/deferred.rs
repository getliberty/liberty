//! Chains with a parameter bracket (`a[$p]`, `a[$lo..$hi]`): groq-js
//! inlines parameters before it classifies a bracket, so such a chain is
//! lowered as a deferred chain ([`defer`]) and composed once `bind` knows
//! the parameter values ([`resolve_bound`]).

use super::bracket::{self, Bracket, SliceBounds};
use super::traversal::{self, Step, StepKind};
use crate::ir::{NestedElement, Node, NodeKind, node_kinds};
use crate::syntax::Span;
use crate::{Error, Invariant};

/// Resolves a `ParamBracket` once its parameters are bound.
///
/// Called by `bind` children first, so it sees the links of a deferred
/// chain (see [`defer`]) before the chain itself:
/// - an inner bracket link (`index` a restricted constant) becomes its
///   classified step on `base`;
/// - an inner slice link (`index` an `InRange`) becomes a `Slice` on `base`;
/// - the outer node (`index` the raw chain) recomposes the whole chain on
///   `base` with the traversal algebra.
pub(crate) fn resolve_bound(base: Node, index: Node, span: Span) -> Result<Node, Error> {
    if let NodeKind::InRange { lo, hi, end, .. } = index.kind {
        let SliceBounds::Constant { start, end } = bracket::slice(*lo, *hi, end, span)? else {
            return Err(unbound(span, None));
        };
        let kind = NodeKind::Slice {
            base: Box::new(base),
            start,
            end,
        };
        return Ok(Node::new(kind, span));
    }
    if bracket::is_restricted(&index) {
        let base = Box::new(base);
        let kind = match bracket::classify(index)? {
            Bracket::Element(index) => NodeKind::ElementAccess {
                base,
                index,
                nested: NestedElement::Index,
            },
            Bracket::Attribute(key) => NodeKind::AttributeAccess { base, key },
            Bracket::Filter(predicate) => NodeKind::Filter {
                base,
                predicate: Box::new(predicate),
            },
            Bracket::Deferred(_) => return Err(unbound(span, None)),
        };
        return Ok(Node::new(kind, span));
    }
    let steps: Vec<Step> = raw_steps(index).map_err(|node| unbound(span, Some(&node)))?;
    Ok(traversal::compose(base, false, steps, span))
}

/// A parameter link survived binding: an internal invariant, not a user
/// error (`bind` substitutes every parameter or fails first). Points at the
/// unexpected node when there is one.
fn unbound(span: Span, unexpected: Option<&Node>) -> Error {
    let span = unexpected.map_or(span, |node| node.span);
    Error::internal(Invariant::UnboundParameter, span)
}

/// Lowers a chain whose composition waits for `bind`.
///
/// Encoded with existing IR nodes, so `bind` needs no special case:
/// `ParamBracket { base: <chain base>, index: <raw chain> }`. The raw chain
/// is every step applied directly to `This`, outermost last; a parameter
/// bracket is an inner `ParamBracket { base: <previous step>, index }`
/// (`index` an `InRange` for a slice). `bind` resolves the inner links first
/// (children first) into plain steps, then the outer node recomposes the
/// whole chain ([`resolve_bound`]). A chain on an array base starts
/// with an `ArrayCoerce` step, which composes like groq-js's
/// `traverseArray(identity, …)` and is the identity on the arrays such a
/// base evaluates to.
pub(super) fn defer(base: Node, array_base: bool, steps: Vec<Step>, span: Span) -> Node {
    let mut raw = Node::new(NodeKind::This, span);
    if array_base {
        raw = Node::new(NodeKind::ArrayCoerce(Box::new(raw)), span);
    }
    for step in steps {
        raw = step.apply(raw);
    }
    Node::new(
        NodeKind::ParamBracket {
            base: Box::new(base),
            index: Box::new(raw),
        },
        span,
    )
}

/// The steps of a deferred raw chain whose parameter links are resolved, in
/// source order; `Err(raw)` when `raw` is not such a chain.
fn raw_steps(raw: Node) -> Result<Vec<Step>, Node> {
    let mut steps = Vec::new();
    let mut node = raw;
    loop {
        let span = node.span;
        let (kind, base) = match node.kind {
            NodeKind::This => break,
            NodeKind::AttributeAccess { base, key } => (StepKind::Attribute(key), base),
            NodeKind::Deref { base } => (StepKind::Deref, base),
            NodeKind::ElementAccess { base, index, .. } => (StepKind::Element(index), base),
            NodeKind::Slice { base, start, end } => (StepKind::Slice { start, end }, base),
            NodeKind::Filter { base, predicate } => (StepKind::Filter(*predicate), base),
            NodeKind::ArrayCoerce(base) => (StepKind::ArrayCoerce, base),
            NodeKind::Projection {
                base,
                object,
                non_object,
            } => (StepKind::Projection(object, non_object), base),
            node_kinds!(
                unchained,
                NodeKind::Map { .. },
                NodeKind::FlatMap { .. },
                NodeKind::Indexed { .. },
            ) => return Err(node),
        };
        steps.push(Step { kind, span });
        node = *base;
    }
    steps.reverse();
    Ok(steps)
}
