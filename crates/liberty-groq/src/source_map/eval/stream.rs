//! Streaming `(Value, Provenance)` pipelines with early stopping (`[0]`,
//! non-negative slices) and `->` batch prefetching (`eval::nodes::deref::batch`).

use super::dispatch::{Root, SourceMapState, TrackedScope, is_document_stream};
use super::traverse::{link, value};
use crate::Error;
use crate::eval::{Consumer, DerefChunkBuffer, Evaluator, Flow, deref_prefetch};
use crate::ir::{Node, NodeKind};
use crate::source::{AttrPath, DocumentSource};
use crate::source_map::model::{Provenance, Tracked};
use crate::value::{Container, Value};

/// Sink consuming streamed `(Value, Provenance)` items until `Flow::Break(())`.
pub(super) type TrackedSink<'a, 's, S> =
    dyn FnMut(&mut Evaluator<'s, S>, &mut SourceMapState, Tracked) -> Result<Flow, Error> + 'a;

/// Streams elements of `node` (rooted at `root`) to `sink`; returns `Ok(false)`
/// when `node` is not an array.
pub(super) fn stream<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    node: &Node,
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    if is_document_stream(node) {
        let mut tracked = |ev: &mut Evaluator<'s, S>, doc| {
            let prov = Provenance::from_doc(&doc);
            sink(ev, state, Tracked::new(doc, prov))
        };
        return ev.each(node, &root.scope.eval, &mut tracked, consumer);
    }
    match &node.kind {
        NodeKind::Filter { base, predicate } => {
            stream_filter(ev, state, (base, predicate), root, sink, consumer)
        }
        NodeKind::Map {
            base,
            body,
            deref_paths,
        } => stream_map(ev, state, (base, body), deref_paths, root, sink, consumer),
        NodeKind::FlatMap { base, body } => {
            stream_flat_map(ev, state, (base, body), root, sink, consumer)
        }
        NodeKind::ArrayCoerce(base) => {
            ev.tick()?;
            stream(ev, state, base, root, sink, consumer)
        }
        NodeKind::Slice { base, start, end } if *start >= 0 && *end >= 0 => {
            stream_slice(ev, state, base, *start, *end, root, sink)
        }
        NodeKind::This => match root.this {
            Value::Array(items) => feed_array(ev, state, items, root.prov, sink).map(|_| true),
            _ => Ok(false),
        },
        _ => materialised(ev, state, node, root, sink),
    }
}

/// Materialises a streamed array node (`Map`, `FlatMap`, `Filter`, non-negative
/// `Slice`) into `(Value::Array, Provenance::Array)`. `O(N)`.
pub(super) fn collect_stream<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    ev.container(Container::Array)?;
    let mut vals = Vec::new();
    let mut provs = Vec::new();
    let mut sink = |ev: &mut Evaluator<'_, S>, _state: &mut SourceMapState, item: Tracked| {
        ev.output(1)?;
        vals.push(item.value);
        provs.push(item.prov);
        Ok(Flow::Continue(()))
    };
    let is_array = stream(ev, state, node, root, &mut sink, Consumer::Whole)?;
    if is_array {
        Ok(Tracked::new(
            Value::array(vals),
            Provenance::Array(provs.into()),
        ))
    } else {
        Ok(Tracked::untracked(Value::Null))
    }
}

/// Streams `base[predicate]` with a fresh `Frame` so `NodeKind::Invariant`
/// cells cache across elements of this filter evaluation.
fn stream_filter<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    (base, predicate): (&Node, &Node),
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    let frame = ev.next_frame();
    let mut matching = |ev: &mut Evaluator<'s, S>, state: &mut SourceMapState, item: Tracked| {
        if ev.condition(predicate, &root.scope.eval.framed(&item.value, frame))? {
            sink(ev, state, item)
        } else {
            Ok(Flow::Continue(()))
        }
    };
    stream(ev, state, base, root, &mut matching, consumer)
}

/// Streams `base` mapped through `body`, batch-prefetching `->` references per
/// chunk identically to `eval::nodes::deref::batch::map` (`O(log N + N/256)` gets).
fn stream_map<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    (base, body): (&Node, &Node),
    paths: &[AttrPath],
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    if paths.is_empty() {
        let mut mapped = |ev: &mut Evaluator<'s, S>, state: &mut SourceMapState, item: Tracked| {
            let mapped = link(ev, state, body, Root::of(&item, root.scope))?;
            sink(ev, state, mapped)
        };
        return stream(ev, state, base, root, &mut mapped, consumer);
    }
    let mut chunk: DerefChunkBuffer<Tracked> = DerefChunkBuffer::new(base, consumer);
    let mut chunked = |ev: &mut Evaluator<'s, S>, state: &mut SourceMapState, item: Tracked| {
        if !chunk.push(item) {
            return Ok(Flow::Continue(()));
        }
        drain_chunk(ev, state, chunk.items_mut(), body, paths, root.scope, sink)
    };
    let is_array = stream(ev, state, base, root, &mut chunked, consumer)?;
    if !chunk.is_empty() {
        match drain_chunk(ev, state, chunk.items_mut(), body, paths, root.scope, sink)? {
            Flow::Continue(()) | Flow::Break(()) => {}
        }
    }
    Ok(is_array)
}

fn drain_chunk<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    chunk: &mut Vec<Tracked>,
    body: &Node,
    paths: &[AttrPath],
    scope: &TrackedScope<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
) -> Result<Flow, Error> {
    let added = deref_prefetch(ev, chunk.iter().map(|t| &t.value), paths)?;
    let flow = (|| -> Result<Flow, Error> {
        for item in chunk.drain(..) {
            let mapped = link(ev, state, body, Root::of(&item, scope))?;
            if sink(ev, state, mapped)?.is_break() {
                return Ok(Flow::Break(()));
            }
        }
        Ok(Flow::Continue(()))
    })();
    chunk.clear();
    ev.prefetched_mut().forget(&added);
    flow
}

fn stream_flat_map<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    (base, body): (&Node, &Node),
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    let mut spliced = |ev: &mut Evaluator<'s, S>, state: &mut SourceMapState, item: Tracked| {
        let mapped = link(ev, state, body, Root::of(&item, root.scope))?;
        if let Value::Array(sub) = &mapped.value {
            feed_array(ev, state, sub, &mapped.prov, sink)
        } else {
            sink(ev, state, mapped)
        }
    };
    stream(ev, state, base, root, &mut spliced, consumer)
}

fn stream_slice<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    base: &Node,
    start: i64,
    end: i64,
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
) -> Result<bool, Error> {
    ev.tick()?;
    let mut pos = 0_i64;
    let mut windowed = |ev: &mut Evaluator<'s, S>, state: &mut SourceMapState, item: Tracked| {
        let current = pos;
        pos = pos.saturating_add(1);
        if current >= end {
            return Ok(Flow::Break(()));
        }
        if current < start {
            return Ok(Flow::Continue(()));
        }
        let flow = sink(ev, state, item)?;
        if pos >= end {
            Ok(Flow::Break(()))
        } else {
            Ok(flow)
        }
    };
    stream(ev, state, base, root, &mut windowed, Consumer::MayStop)
}

fn materialised<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    node: &Node,
    root: Root<'_>,
    sink: &mut TrackedSink<'_, 's, S>,
) -> Result<bool, Error> {
    let tracked = value(ev, state, node, root)?;
    match &tracked.value {
        Value::Array(items) => feed_array(ev, state, items, &tracked.prov, sink).map(|_| true),
        _ => Ok(false),
    }
}

fn feed_array<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    state: &mut SourceMapState,
    items: &[Value],
    prov: &Provenance,
    sink: &mut TrackedSink<'_, 's, S>,
) -> Result<Flow, Error> {
    for (idx, item) in items.iter().enumerate() {
        let item_prov = prov.elem(idx, item);
        if sink(ev, state, Tracked::new(item.clone(), item_prov))?.is_break() {
            return Ok(Flow::Break(()));
        }
    }
    Ok(Flow::Continue(()))
}
