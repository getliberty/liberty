//! Legacy GROQ (`0.1`) traversal composition outside every filter and
//! projection. groq-js
//! has no legacy mode; these rules are read off the hosted engine's
//! recorded results in the GROQ test suite (`legacy/*.yml`).
//!
//! The steps are folded left to right through three states:
//!
//! - **Stream**: the elements of `*`, an array literal, a pipe call or a
//!   dereference that was mapped. Filters, `[n]` and slices select
//!   elements (`[n]` with `n` read as `|n|`); attributes, projections and
//!   `->` map over them; `[]` changes nothing.
//! - **Plain**: one value. `[n]` indexes, except that an array of arrays
//!   yields its first element whatever `n` is; a filter keeps the whole
//!   value when its predicate (evaluated in the enclosing scope) is true
//!   and is null otherwise; a slice changes nothing; `[]` makes the value
//!   Mapped.
//! - **Mapped**: an array marked by `[]`. Attributes map one level over its
//!   elements and never flatten; `[n]`, filters and slices act as on Plain.
//!
//! `->` is null here in every state (mapped over Stream and Mapped
//! values). A filter whose predicate is a constant decides the whole value
//! in every state but a stream of documents (`*`). Parentheses do not end a
//! chain (`(a[]).b` composes as `a[].b`, `chain::lower`). Complexity:
//! O(steps), at lowering time only.

use super::chain::{Step, StepKind};
use crate::ir::{NestedElement, Node, NodeKind, NonObject};
use crate::syntax::Span;
use crate::value::{Key, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// A Stream of `*`, filtered or sliced: even a constant filter selects
    /// documents one by one (`*[false]` is `[]`).
    Documents,
    Stream,
    Plain,
    Mapped,
}

/// Composes `steps` (in source order) on `base`; `stream` when `base` is
/// `*`, an array literal or a pipe call.
pub(crate) fn compose(base: Node, stream: bool, steps: Vec<Step>) -> Node {
    let mut state = match (stream, &base.kind) {
        (true, NodeKind::Everything) => State::Documents,
        (true, _) => State::Stream,
        (false, _) => State::Plain,
    };
    let mut node = base;
    for step in steps {
        (node, state) = apply(node, state, step);
    }
    node
}

fn apply(base: Node, state: State, step: Step) -> (Node, State) {
    let span = step.span;
    // What mapping over the elements leaves: no longer whole documents.
    let mapped = match state {
        State::Documents => State::Stream,
        other => other,
    };
    match (step.kind, state) {
        (StepKind::Attribute(key), State::Plain) => (attribute(base, key, span), State::Plain),
        (StepKind::Attribute(key), _) => {
            let body = attribute(this(span), key, span);
            (map(base, body, span), mapped)
        }
        (StepKind::Deref, State::Plain) => (null(span), State::Plain),
        (StepKind::Deref, _) => (map(base, null(span), span), State::Stream),
        (StepKind::Projection(object, _), State::Plain) => {
            (projection(base, object, span), State::Plain)
        }
        (StepKind::Projection(object, _), _) => {
            let body = projection(this(span), object, span);
            (map(base, body, span), mapped)
        }
        (StepKind::ArrayCoerce, State::Plain) => (
            Node::new(NodeKind::ArrayCoerce(Box::new(base)), span),
            State::Mapped,
        ),
        (StepKind::Filter(predicate), State::Documents | State::Stream)
            if state == State::Documents || predicate.as_const().is_none() =>
        {
            (filter(base, predicate, span), state)
        }
        (StepKind::Filter(predicate), _) => (when(predicate, base, span), state),
        (StepKind::Element(index), State::Documents | State::Stream) => (
            element(base, index.saturating_abs(), NestedElement::Index, span),
            State::Plain,
        ),
        (StepKind::Element(index), _) => (
            element(base, index, NestedElement::First, span),
            State::Plain,
        ),
        (StepKind::Slice { start, end }, State::Documents | State::Stream) => {
            (slice(base, stream_slice(start, end), span), state)
        }
        // `[]` on a stream or a mapped array, a slice of one value.
        (StepKind::ArrayCoerce | StepKind::Slice { .. }, _) => (base, state),
        // Chains with parameter brackets are composed at bind
        // (`lower::bracket`), never here.
        (kind @ (StepKind::ParamBracket(_) | StepKind::ParamSlice { .. }), _) => {
            (Step { kind, span }.apply(base), state)
        }
    }
}

/// The bounds of a slice of a stream: `start` and the exclusive `end` as
/// [`super::slice_end`] normalised them. The legacy engine takes `end -
/// start` elements from `start`: a negative start or count selects
/// nothing, except a count of `-1`, which takes every element from
/// `start` on (`[3..1]`).
fn stream_slice(start: i64, end: i64) -> (i64, i64) {
    const EMPTY: (i64, i64) = (0, 0);
    // `slice_end` turned a written inclusive `-1` into `i64::MAX`.
    let count = if end == i64::MAX {
        start.saturating_neg()
    } else {
        end.saturating_sub(start)
    };
    match count {
        _ if start < 0 => EMPTY,
        -1 => (start, i64::MAX),
        count if count < 0 => EMPTY,
        count => (start, start.saturating_add(count)),
    }
}

fn this(span: Span) -> Node {
    Node::new(NodeKind::This, span)
}

fn null(span: Span) -> Node {
    Node::new(NodeKind::Const(Value::Null), span)
}

fn attribute(base: Node, key: Key, span: Span) -> Node {
    Node::new(
        NodeKind::AttributeAccess {
            base: Box::new(base),
            key,
        },
        span,
    )
}

fn element(base: Node, index: i64, nested: NestedElement, span: Span) -> Node {
    Node::new(
        NodeKind::ElementAccess {
            base: Box::new(base),
            index,
            nested,
        },
        span,
    )
}

fn filter(base: Node, predicate: Node, span: Span) -> Node {
    Node::new(
        NodeKind::Filter {
            base: Box::new(base),
            predicate: Box::new(predicate),
        },
        span,
    )
}

fn slice(base: Node, (start, end): (i64, i64), span: Span) -> Node {
    Node::new(
        NodeKind::Slice {
            base: Box::new(base),
            start,
            end,
        },
        span,
    )
}

fn projection(base: Node, object: Box<[crate::ir::ObjectItem]>, span: Span) -> Node {
    Node::new(
        NodeKind::Projection {
            base: Box::new(base),
            object,
            non_object: NonObject::Project,
        },
        span,
    )
}

fn map(base: Node, body: Node, span: Span) -> Node {
    Node::map(base, body, span)
}

/// `base` when `predicate` is true in the enclosing scope, else null.
fn when(predicate: Node, base: Node, span: Span) -> Node {
    Node::new(
        NodeKind::Select {
            alternatives: Box::new([(predicate, base)]),
            fallback: None,
        },
        span,
    )
}

#[cfg(test)]
mod tests {
    use super::stream_slice;
    use crate::lower::traversal::slice_end;
    use crate::semantics::RangeEnd;

    fn inclusive(start: i64, end: i64) -> (i64, i64) {
        stream_slice(start, slice_end(end, RangeEnd::Inclusive))
    }

    #[test]
    fn stream_slices_take_end_minus_start_elements() {
        assert_eq!(inclusive(1, 2), (1, 3));
        assert_eq!(inclusive(3, 1), (3, i64::MAX), "a count of -1 is unlimited");
        assert_eq!(inclusive(0, -1), (0, 0));
        assert_eq!(inclusive(1, -2), (0, 0));
        assert_eq!(inclusive(-3, -1), (0, 0));
        assert_eq!(stream_slice(-3, -1), (0, 0));
        assert_eq!(stream_slice(1, 3), (1, 3));
    }
}
