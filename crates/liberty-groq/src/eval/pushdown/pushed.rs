//! The scans whose slice a window or an index may push: plain or ordered.

use super::ordered::OrderedScan;
use super::scan::{DocumentScan, ScanSink};
use crate::Error;
use crate::eval::{Evaluator, Scope};
use crate::ir::Node;
use crate::source::{DocumentSource, Slice};

/// A scan whose slice a window or an index may push: `*`, `*[f]`, or
/// either `| order(…)` by plain paths.
pub(crate) enum PushedScan<'n> {
    Plain(DocumentScan<'n>),
    Ordered(OrderedScan<'n>),
}

impl<'n> PushedScan<'n> {
    /// The pushed scan `node` is, if any.
    pub(crate) fn of(node: &'n Node) -> Option<Self> {
        DocumentScan::of(node)
            .map(Self::Plain)
            .or_else(|| OrderedScan::of_pipe(node).map(Self::Ordered))
    }

    /// Streams the scan's documents, limited to `slice`, to `sink` with
    /// their positions until it breaks; returns the position after the
    /// last one passed.
    pub(crate) fn stream<'s, S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'s, S>,
        slice: Option<Slice>,
        scope: &Scope<'_>,
        sink: &mut ScanSink<'_, 's, S>,
    ) -> Result<usize, Error> {
        match self {
            Self::Plain(scan) => {
                let request =
                    scan.request(ev.params(), ev.context().sanity.as_ref(), Vec::new(), slice);
                scan.stream(ev, &request, scope, sink)
            }
            Self::Ordered(scan) => scan.stream(ev, slice, scope, sink),
        }
    }
}
