//! Batched `->` (audit row `store/deref-roundtrip-per-ref`): a map whose
//! body always dereferences plain paths of its element (`*[…][0...50]{…,
//! author->name}`) takes its elements in chunks, fetches the documents
//! every chunk's `_ref`s name with one [`DocumentSource::get`] (one
//! statement in the store), and [`resolve`](super::resolve) reads them
//! from there. Results are the same: `get` is the lookup `->` makes, under
//! the same perspective and access, in one snapshot.
//!
//! A chunk is read before its bodies run, so chunks only ever hold
//! elements the query reads: a map consumed whole ([`Consumer::Whole`],
//! materialised as a value) starts with the slice it maps when its base is
//! one (`[a...b]`: that page is asked of the source anyway), else one
//! element, doubling up to [`MAX_CHUNK`]; `n` elements cost `O(log n)`
//! fetches then one per [`MAX_CHUNK`]. A map whose consumer may stop
//! early ([`Consumer::MayStop`]: `[n]`, a slice, `count`, any stream) maps
//! one element at a time, its `->`s fetched together. Only the `->`s that
//! run for every element are fetched: not those under a condition
//! (`cond => {…}`), in a function, a filter or a nested scope. So no
//! document is read, and no step charged, that one lookup per `->` would
//! not; each fetched document is charged as the lookup that reads it (the
//! probe in `resolve`), and released after its chunk.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::resolve::ref_id;
use crate::Error;
use crate::eval::nodes::traverse::{link, stream};
use crate::eval::{Evaluator, Flow, Scope, Sink};
use crate::ir::{Node, NodeKind};
use crate::source::{AttrPath, DocumentSource, SourceError};
use crate::value::Value;

/// The most elements one fetch is made for.
pub(crate) const MAX_CHUNK: usize = 256;

/// Whether every element a map streams is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Consumer {
    /// The map is materialised: every element is mapped.
    Whole,
    /// The consumer may stop after any element.
    MayStop,
}

/// The documents fetched for the chunk being mapped, by id (null for one
/// that is missing or not visible).
#[derive(Debug, Default)]
pub(crate) struct Prefetched(HashMap<Arc<str>, Value>);

impl Prefetched {
    pub(crate) fn get(&self, id: &str) -> Option<&Value> {
        self.0.get(id)
    }
}

/// Lazily allocated chunk buffer shared by `deref::map` and
/// `source_map::eval::stream::stream_map`: reserves on the first item (zero
/// allocation for empty bases) and doubles up to [`MAX_CHUNK`] when
/// `Consumer::Whole`.
pub(crate) struct ChunkBuffer<T> {
    items: Vec<T>,
    size: usize,
    consumer: Consumer,
}

impl<T> ChunkBuffer<T> {
    pub(crate) fn new(base: &Node, consumer: Consumer) -> Self {
        Self {
            items: Vec::new(),
            size: first_chunk(base, consumer),
            consumer,
        }
    }

    /// Appends `item` and returns `true` when the chunk reached its target
    /// size (advancing the target size for the next chunk).
    pub(crate) fn push(&mut self, item: T) -> bool {
        if self.items.is_empty() {
            self.items.reserve(self.size);
        }
        self.items.push(item);
        if self.items.len() < self.size {
            return false;
        }
        if self.consumer == Consumer::Whole {
            self.size = (self.size * 2).min(MAX_CHUNK);
        }
        true
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn items_mut(&mut self) -> &mut Vec<T> {
        &mut self.items
    }
}

/// Streams `base` mapped through `body` to `sink`; `Ok(false)` when
/// `base` is not an array. When `paths` (precomputed on `NodeKind::Map` at
/// lowering) is non-empty, the documents each chunk of elements names are
/// fetched first in one `get`.
pub(crate) fn map<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    (base, body): (&Node, &Node),
    paths: &[AttrPath],
    this: &Value,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
    consumer: Consumer,
) -> Result<bool, Error> {
    if paths.is_empty() {
        return stream(ev, base, this, scope, &mut |ev, item| {
            let mapped = link(ev, body, &item, scope)?;
            sink(ev, mapped)
        });
    }
    let mut chunk = ChunkBuffer::new(base, consumer);
    let is_array = stream(ev, base, this, scope, &mut |ev, item| {
        if !chunk.push(item) {
            return Ok(Flow::Continue(()));
        }
        drain(ev, chunk.items_mut(), body, paths, scope, sink)
    })?;
    if !chunk.is_empty() {
        // The base has ended, so whether the sink wants more is moot.
        match drain(ev, chunk.items_mut(), body, paths, scope, sink)? {
            Flow::Continue(()) | Flow::Break(()) => {}
        }
    }
    Ok(is_array)
}

/// The first chunk: the slice `base` is when the map is consumed whole,
/// else one element.
pub(crate) fn first_chunk(base: &Node, consumer: Consumer) -> usize {
    match base.kind {
        NodeKind::Slice { start, end, .. }
            if consumer == Consumer::Whole && start >= 0 && end > start =>
        {
            (start..end).take(MAX_CHUNK).count()
        }
        _ => 1,
    }
}

/// Fetches the chunk's documents, maps each element to `sink` until it
/// breaks, then forgets them; the chunk is left empty.
fn drain<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    chunk: &mut Vec<Value>,
    body: &Node,
    paths: &[AttrPath],
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
) -> Result<Flow, Error> {
    let added = prefetch(ev, chunk.iter(), paths)?;
    let mut mapped = || -> Result<Flow, Error> {
        for item in chunk.drain(..) {
            let value = link(ev, body, &item, scope)?;
            if sink(ev, value)?.is_break() {
                return Ok(Flow::Break(()));
            }
        }
        Ok(Flow::Continue(()))
    };
    let flow = mapped();
    chunk.clear();
    ev.prefetched_mut().forget(&added);
    flow
}

/// Fetches, in one `get`, the documents the `_ref`s at `paths` of `items`
/// name that are not fetched yet; returns the ids it added.
pub(crate) fn prefetch<'a, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    items: impl IntoIterator<Item = &'a Value>,
    paths: &[AttrPath],
) -> Result<Vec<Arc<str>>, Error> {
    let mut wanted: Vec<&str> = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        for path in paths {
            let Some(id) = path.get(item).and_then(ref_id) else {
                continue;
            };
            if ev.prefetched().get(id).is_none() && seen.insert(id) {
                wanted.push(id);
            }
        }
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let found = ev.source().get(&wanted)?;
    if found.len() != wanted.len() {
        return Err(SourceError::new(ShortAnswer {
            asked: wanted.len(),
            answered: found.len(),
        })
        .into());
    }
    let ids: Vec<Arc<str>> = wanted.into_iter().map(Arc::from).collect();
    let prefetched = ev.prefetched_mut();
    for (id, document) in ids.iter().zip(found) {
        prefetched
            .0
            .insert(Arc::clone(id), document.unwrap_or(Value::Null));
    }
    Ok(ids)
}

impl Prefetched {
    /// Drops the documents of `ids`.
    pub(crate) fn forget(&mut self, ids: &[Arc<str>]) {
        for id in ids {
            self.0.remove(id);
        }
    }
}

/// A source broke the [`DocumentSource::get`] contract: one answer per id.
#[derive(Debug, thiserror::Error)]
#[error("the source answered {answered} documents when asked for {asked} ids")]
struct ShortAnswer {
    asked: usize,
    answered: usize,
}

#[cfg(test)]
mod tests {
    use super::{ChunkBuffer, Consumer};
    use crate::ir::{Node, NodeKind};
    use crate::syntax::Span;

    #[test]
    fn chunk_buffer_is_empty_tracks_items() {
        let base = Node::new(NodeKind::This, Span::empty(0));
        let mut buf: ChunkBuffer<u32> = ChunkBuffer::new(&base, Consumer::Whole);
        assert!(buf.is_empty());
        let _full = buf.push(1);
        assert!(!buf.is_empty());
        buf.items_mut().clear();
        assert!(buf.is_empty());
    }
}
