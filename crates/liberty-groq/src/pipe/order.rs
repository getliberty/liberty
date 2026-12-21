//! `| order(…)`: a stable sort by the GROQ total order (spec §12
//! `order()`, groq-js `pipeFunctions.ts:13-95`).
//!
//! The documented materialisation point: the base is collected, each
//! element's sort keys are evaluated exactly once (`n·k` evaluations for
//! `n` elements and `k` keys, stored flat in one buffer), and an index
//! permutation is sorted with a stable merge sort ([`try_sort_by`]):
//! `O(n log n)` key comparisons, each `O(k)` plus the text it reads. Equal
//! keys keep the input order, which is groq-js's index tie-break. A caller
//! that reads only the first `k` elements (`[n]`, `[a...b]`: [`leading`])
//! has just those found and sorted ([`try_first_by`]) when `k² ≤ n`, which
//! compares no more than the whole sort may.
//!
//! A scan of `*` ordered by plain paths first asks its source for the
//! order ([`OrderedScan`], `eval::pushdown`): rows a source returns in
//! order are not sorted again, and the [`Sorter`] runs only when it did
//! not.
//!
//! Budget: the sort's `n·⌈log₂ n⌉·k` comparisons are charged as steps
//! before it runs (SEC-15); a comparison of text keys also pays the bytes
//! it reads as it runs (`Evaluator::read`), so the step limit and the
//! deadline stop a sort of long keys mid-way. What the keys hold is
//! released once the sort has dropped them (the sorted items stay
//! counted).

use std::cmp::Ordering;

use super::try_sort::{try_first_by, try_sort_by};
use super::{PipeArg, PipeFunc};
use crate::Error;
use crate::eval::{Consumer, Evaluator, Flow, Held, OrderedScan, Scope, compared_bytes};
use crate::ir::{Node, NodeKind};
use crate::semantics::OrderRules;
use crate::source::DocumentSource;
use crate::syntax::Span;
use crate::value::Value;

/// `base | order(args)`: null unless `base` is an array. Under
/// [`OrderRules::Legacy`] only a null base is null; any other non-array sorts to `[]`.
pub(crate) fn order<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    args: &[PipeArg],
    rules: OrderRules,
    scope: &Scope<'_>,
    _span: Span,
) -> Result<Value, Error> {
    order_first(ev, base, (args, rules), usize::MAX, scope)
}

/// The value of `node` for a caller that reads only its first `count`
/// elements, when `node` is an `order()` pipe; `None` (and nothing
/// evaluated) when it is not. Charged as evaluating `node` is, but for the
/// comparisons of long keys, which pay per comparison made.
pub(crate) fn leading<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    count: usize,
    scope: &Scope<'_>,
) -> Result<Option<Value>, Error> {
    let NodeKind::Pipe {
        base,
        func: PipeFunc::Order(rules),
        args,
    } = &node.kind
    else {
        return Ok(None);
    };
    ev.tick()?;
    order_first(ev, base, (args, *rules), count, scope).map(Some)
}

/// [`order`], cut to at least its first `count` elements.
fn order_first<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    (args, rules): (&[PipeArg], OrderRules),
    count: usize,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    if let Some(scan) = OrderedScan::of(base, args, rules) {
        let mut items = Vec::new();
        scan.stream(ev, None, scope, &mut |_, item, _| {
            items.push(item);
            Ok(Flow::Continue(()))
        })?;
        return Ok(Value::array(items));
    }
    let mut sorter = Sorter::new(args, rules);
    match rules {
        OrderRules::Modern => {
            let mut add = |ev: &mut Evaluator<'_, S>, item: Value| {
                sorter.add(ev, scope, item)?;
                Ok(Flow::Continue(()))
            };
            let is_array = ev.each(base, scope, &mut add, Consumer::Whole)?;
            if !is_array {
                return Ok(Value::Null);
            }
        }
        OrderRules::Legacy => match ev.eval(base, scope)? {
            Value::Null => return Ok(Value::Null),
            Value::Array(elements) => {
                // O(1) per element: a `Value` clone shares its heap part.
                for element in elements.iter() {
                    sorter.add(ev, scope, element.clone())?;
                }
            }
            _ => return Ok(Value::array(Vec::new())),
        },
    }
    Ok(Value::array(sorter.finish_first(ev, count)?))
}

/// The stable sort of one `order(args)`: each added item's keys are
/// evaluated once, then [`finish`](Self::finish) sorts the permutation.
pub(crate) struct Sorter<'a> {
    args: &'a [PipeArg],
    rules: OrderRules,
    items: Vec<Value>,
    /// `args.len()` keys per item, flat.
    keys: Vec<Value>,
    key_held: Held,
}

impl<'a> Sorter<'a> {
    pub(crate) fn new(args: &'a [PipeArg], rules: OrderRules) -> Self {
        Self {
            args,
            rules,
            items: Vec::new(),
            keys: Vec::new(),
            key_held: Held::default(),
        }
    }

    /// Adds `item` (an output) with its keys, evaluated in `scope`.
    pub(crate) fn add<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        scope: &Scope<'_>,
        item: Value,
    ) -> Result<(), Error> {
        ev.output(1)?;
        let inner = scope.nested(&item);
        let mark = ev.mark();
        for arg in self.args {
            self.keys.push(ev.eval(arg.node(), &inner)?);
        }
        self.key_held += ev.held_since(mark);
        self.items.push(item);
        Ok(())
    }

    /// The first `count` items in order (all of them when that is as cheap),
    /// for a caller that reads no more. The sort is charged before it runs.
    pub(crate) fn finish_first<S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'_, S>,
        count: usize,
    ) -> Result<Vec<Value>, Error> {
        self.sort(ev, count).map(|(items, _)| items)
    }

    /// The items in order together with their original input indices.
    pub(crate) fn finish_with_indices<S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<(Vec<Value>, Vec<usize>), Error> {
        self.sort(ev, usize::MAX)
    }

    fn sort<S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'_, S>,
        count: usize,
    ) -> Result<(Vec<Value>, Vec<usize>), Error> {
        let Self {
            args,
            rules,
            mut items,
            keys,
            key_held,
        } = self;
        let width = args.len();
        let n = items.len();
        let depth = n.bit_width() as usize;
        ev.visit(n.saturating_mul(depth).saturating_mul(width))?;
        let mut compare = |&a: &usize, &b: &usize| {
            let (a, b) = (
                &keys[a * width..(a + 1) * width],
                &keys[b * width..(b + 1) * width],
            );
            let read = a.iter().zip(b).map(|(a, b)| compared_bytes(a, b)).sum();
            ev.read(read)?;
            Ok::<_, Error>(compare_keys(a, b, args, rules))
        };
        let permutation = if count.saturating_mul(count) <= n {
            try_first_by(0..n, count, &mut compare)?
        } else {
            let mut permutation: Vec<usize> = (0..n).collect();
            if width > 0 {
                try_sort_by(&mut permutation, &mut compare)?;
            }
            permutation
        };
        drop(keys);
        ev.release_held(key_held);
        let sorted = permutation
            .iter()
            .map(|&index| std::mem::replace(&mut items[index], Value::Null))
            .collect();
        Ok((sorted, permutation))
    }
}

/// Lexicographic over the keys; `desc` reverses its key only.
fn compare_keys(a: &[Value], b: &[Value], args: &[PipeArg], rules: OrderRules) -> Ordering {
    for ((a, b), arg) in a.iter().zip(b).zip(args) {
        let ordering = rules.compare(a, b);
        let ordering = arg.direction().apply(ordering);
        if ordering.is_ne() {
            return ordering;
        }
    }
    Ordering::Equal
}
