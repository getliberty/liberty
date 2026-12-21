//! Streaming a traversal chain: `*`, `Filter`, `Map`, `FlatMap`,
//! `ArrayCoerce` and slices with non-negative bounds hand their elements to
//! a sink one by one; `[n]` (n ≥ 0) and slices stop the stream as soon as
//! they have their elements (`*[p][0]` reads documents up to the first
//! match). A rejected element is dropped where it was produced: the
//! predicate reads it through a borrowed nested [`Scope`], with no clone and
//! no allocation. A node that cannot stream is built whole first, O(n).

use super::value::{link, value};
use crate::Error;
use crate::eval::join;
use crate::eval::nodes::deref;
use crate::eval::nodes::window::{Window, scanned};
use crate::eval::pushdown::{DocumentScan, PushedScan};
use crate::eval::{Consumer, Evaluator, Flow, Scope, Sink};
use crate::ir::{Node, NodeKind, node_kinds};
use crate::source::DocumentSource;
use crate::value::Value;

/// Streams the elements of `node`'s value, built whole first; `Ok(false)`
/// when it is not an array.
fn materialised<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    node: &Node,
    this: &Value,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
) -> Result<bool, Error> {
    match value(ev, node, this, scope)? {
        Value::Array(items) => feed(ev, &items, sink).map(|_| true),
        _ => Ok(false),
    }
}

/// Streams the elements of `node` (rooted at `this`) to `sink`; `Ok(false)`
/// when `node` is not an array. A `sink` that wants every element
/// ([`Consumer::Whole`]) makes every link that streams into it one too; a
/// slice stops its base.
pub(crate) fn stream<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    node: &Node,
    this: &Value,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    match &node.kind {
        NodeKind::Filter { base, predicate } => match DocumentScan::of(node) {
            Some(scan) => scanned(ev, PushedScan::Plain(scan), None, scope, sink),
            None => join::filter(ev, (base, predicate), this, scope, sink, consumer),
        },
        NodeKind::Indexed { slot, probe } => join::indexed(ev, *slot, probe, scope, sink),
        NodeKind::Map {
            base,
            body,
            deref_paths,
        } => deref::map(ev, (base, body), deref_paths, this, scope, sink, consumer),
        NodeKind::FlatMap { base, body } => flat_map(ev, (base, body), this, scope, sink, consumer),
        NodeKind::ArrayCoerce(base) => {
            ev.tick()?;
            stream(ev, base, this, scope, sink, consumer)
        }
        NodeKind::Slice { base, start, end } => match Window::new(*start, *end) {
            Some(window) => {
                ev.tick()?;
                window.stream(ev, base, this, scope, sink)
            }
            None => materialised(ev, node, this, scope, sink),
        },
        NodeKind::This => match this {
            Value::Array(items) => feed(ev, items, sink).map(|_| true),
            _ => Ok(false),
        },
        NodeKind::AttributeAccess { .. }
        | NodeKind::ElementAccess { .. }
        | NodeKind::Projection { .. }
        | NodeKind::Deref { .. } => materialised(ev, node, this, scope, sink),
        node_kinds!(unchained) => ev.each(node, scope, sink, consumer),
    }
}

/// groq-js `FlatMap`: streams `body` over each element of `base`, splicing
/// in an array result and keeping anything else (null included) as one element.
fn flat_map<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    (base, body): (&Node, &Node),
    this: &Value,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    let mut spliced = |ev: &mut Evaluator<'s, S>, item: Value| match link(ev, body, &item, scope)? {
        Value::Array(items) => feed(ev, &items, sink),
        other => sink(ev, other),
    };
    stream(ev, base, this, scope, &mut spliced, consumer)
}

/// Hands `items` to `sink` until it breaks.
fn feed<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    items: &[Value],
    sink: &mut Sink<'_, 's, S>,
) -> Result<Flow, Error> {
    for item in items {
        if sink(ev, item.clone())?.is_break() {
            return Ok(Flow::Break(()));
        }
    }
    Ok(Flow::Continue(()))
}
