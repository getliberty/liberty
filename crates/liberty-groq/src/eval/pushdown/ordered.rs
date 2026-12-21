//! `*[f] | order(k…)` with every key a plain attribute path: a scan whose
//! order (and the slice a window or index takes of it) the source may
//! apply. Rows a source returns
//! [`Guarantee::ordered`](crate::Guarantee::ordered) are handed on as they
//! come; otherwise every filtered document is sorted here with the same
//! [`Sorter`] as the unpushed `order()`, charged the same; of a slice, only
//! the documents up to its end are put in order.
//!
//! Exact because both sides sort by the same total order: the source's
//! order is the keys, then scan order (ascending presented `_id`), and
//! `order()` is a stable sort of the scan. A source orders only when it can
//! read the rows in that order (the store: an index-driven path), so an
//! ordered answer costs the positions it reads, which are the ones charged.

use super::scan::{DocumentScan, ScanSink};
use crate::Error;
use crate::eval::{Evaluator, Flow, Scope};
use crate::ir::{Node, NodeKind};
use crate::pipe::{PipeArg, PipeFunc, Sorter};
use crate::semantics::OrderRules;
use crate::source::{DocumentSource, OrderKey, Slice};

/// A scan of `*` (or `*[f]`) ordered by `order(args)`, every key a plain
/// path.
pub(crate) struct OrderedScan<'n> {
    scan: DocumentScan<'n>,
    args: &'n [PipeArg],
    rules: OrderRules,
    keys: Vec<OrderKey>,
}

impl<'n> OrderedScan<'n> {
    /// `base | order(args)` under `rules` as an ordered scan: GROQ 1.x
    /// rules, a scan of `*` as the base and at least one key, each a plain
    /// path. `O(args)`.
    pub(crate) fn of(base: &'n Node, args: &'n [PipeArg], rules: OrderRules) -> Option<Self> {
        if rules != OrderRules::Modern || args.is_empty() {
            return None;
        }
        let scan = DocumentScan::of(base)?;
        let keys = args
            .iter()
            .map(|arg| {
                Some(OrderKey {
                    path: arg.node().attribute_path()?,
                    direction: arg.direction(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            scan,
            args,
            rules,
            keys,
        })
    }

    /// `node` as an ordered scan, when it is a `| order(…)` pipe of one.
    pub(crate) fn of_pipe(node: &'n Node) -> Option<Self> {
        match &node.kind {
            NodeKind::Pipe {
                base,
                func: PipeFunc::Order(rules),
                args,
            } => Self::of(base, args, *rules),
            _ => None,
        }
    }

    /// Streams the filtered documents in order to `sink`, limited to
    /// `slice`, until it breaks; each is an output, as the sort's items
    /// are. Returns the position after the last one passed.
    pub(crate) fn stream<'s, S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'s, S>,
        slice: Option<Slice>,
        scope: &Scope<'_>,
        sink: &mut ScanSink<'_, 's, S>,
    ) -> Result<usize, Error> {
        let Self {
            scan,
            args,
            rules,
            keys,
        } = self;
        let request = scan.request(ev.params(), ev.context().sanity.as_ref(), keys, slice);
        let opened = DocumentScan::open(ev, &request)?;
        if opened.guarantee.ordered() {
            return scan.feed(
                ev,
                opened,
                request.slice,
                scope,
                &mut |ev, item, position| {
                    ev.output(1)?;
                    sink(ev, item, position)
                },
            );
        }
        let mut sorter = Sorter::new(args, rules);
        scan.feed(ev, opened, None, scope, &mut |ev, item, _| {
            sorter.add(ev, scope, item)?;
            Ok(Flow::Continue(()))
        })?;
        // No sink reads past the slice, so no more needs to be in order.
        let end = slice.map_or(usize::MAX, |slice| slice.end);
        let mut passed = 0;
        for (position, item) in sorter.finish_first(ev, end)?.into_iter().enumerate() {
            passed = position + 1;
            if sink(ev, item, position)?.is_break() {
                break;
            }
        }
        Ok(passed)
    }
}
