//! Streaming: the elements of an array-valued node handed to a [`Sink`]
//! one at a time, so a scan (`*`) or a traversal never materialises an
//! array it only filters, slices or counts. `Evaluator::eval` materialises
//! through it only where a value is needed ([`Evaluator::collect`]).

use std::ops::ControlFlow;

use super::{Scope, nodes, reuse};
use crate::Error;
use crate::eval::Evaluator;
use crate::ir::{Node, NodeKind, node_kinds};
use crate::source::{DocumentSource, ScanRequest};
use crate::value::{Container, Value};

/// Whether a streaming sink wants more values.
pub(crate) type Flow = ControlFlow<()>;

/// Whether a sink wants every value it is streamed: a map may then read its
/// elements ahead, to fetch the documents of their `->`s together
/// (`nodes::deref::batch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Consumer {
    /// The sink never breaks: every element is used.
    Whole,
    /// The sink may break after any element.
    MayStop,
}

/// A consumer of streamed values; it may evaluate further through the
/// evaluator it is handed.
pub(crate) type Sink<'k, 's, S> =
    dyn FnMut(&mut Evaluator<'s, S>, Value) -> Result<Flow, Error> + 'k;

impl<'s, S: DocumentSource + ?Sized> Evaluator<'s, S> {
    /// Streams the elements of an array-valued node to `sink` until it
    /// breaks. `Ok(false)` when the node is not an array (the caller yields
    /// null); the sink was then never called. `consumer` says whether the sink
    /// may break.
    pub(crate) fn each(
        &mut self,
        node: &Node,
        scope: &Scope<'_>,
        sink: &mut Sink<'_, 's, S>,
        consumer: Consumer,
    ) -> Result<bool, Error> {
        match &node.kind {
            NodeKind::Everything => self.each_document(sink),
            node_kinds!(steps, NodeKind::Indexed { .. }) => {
                nodes::traverse::each(self, node, scope, sink, consumer)
            }
            NodeKind::Shared { slot, node } => {
                reuse::each(self, *slot, node, scope, sink, consumer)
            }
            // A streamed use of an invariant is not cached (`eval::join`).
            NodeKind::Invariant { node, .. } => self.each(node, scope, sink, consumer),
            node_kinds!(whole) => self.each_of_value(node, scope, sink),
        }
    }

    /// `*`: every document of the source, scanned in order.
    fn each_document(&mut self, sink: &mut Sink<'_, 's, S>) -> Result<bool, Error> {
        self.tick()?;
        let scan = self.source().scan(&ScanRequest::everything())?;
        for document in scan.docs {
            let document = document?;
            self.tick()?;
            if sink(self, document)?.is_break() {
                break;
            }
        }
        Ok(true)
    }

    /// A node that does not stream: its value, then its elements when it is
    /// an array.
    fn each_of_value(
        &mut self,
        node: &Node,
        scope: &Scope<'_>,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<bool, Error> {
        let Value::Array(items) = self.eval(node, scope)? else {
            return Ok(false);
        };
        for item in items.iter() {
            if sink(self, item.clone())?.is_break() {
                break;
            }
        }
        Ok(true)
    }

    /// Materialises an array-valued node (`*`) by streaming it.
    pub(super) fn collect(&mut self, node: &Node, scope: &Scope<'_>) -> Result<Value, Error> {
        self.container(Container::Array)?;
        let mut items = Vec::new();
        let mut sink = |ev: &mut Self, item| {
            ev.output(1)?;
            items.push(item);
            Ok(Flow::Continue(()))
        };
        let is_array = self.each(node, scope, &mut sink, Consumer::Whole)?;
        Ok(if is_array {
            Value::array(items)
        } else {
            Value::Null
        })
    }
}
