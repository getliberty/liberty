//! Scanning `*` with what the query applies to it pushed down: the filter
//! of `*[filter]` (as constraints) and a non-negative slice or index
//! directly on it. The evaluator still applies the whole filter to every
//! document, and slices itself unless the source guarantees the slice
//! ([`Guarantee::sliced`]), so a source that pushes nothing, or only part,
//! gives the same result (Contract C1). Steps are charged like the unpushed
//! traversal: a tick for the scan and one per document read, the positions a
//! source skipped for a pushed slice included. A pushed filter charges only
//! the documents that pass it, and an offset past the end is charged in full.

use super::constraints::implied;
use crate::Error;
use crate::eval::{BoundParams, Evaluator, Flow, SanityScope, Scope};
use crate::ir::{Node, NodeKind};
use crate::source::{DocumentSource, OrderKey, Residual, Scan, ScanRequest, Slice};
use crate::value::Value;

/// A scan of `*`, optionally filtered: what a traversal node reads when it
/// is `*` or `*[predicate]`.
#[derive(Clone, Copy)]
pub(crate) struct DocumentScan<'n> {
    predicate: Option<&'n Node>,
}

/// A consumer of scanned documents, told each one's position among the
/// documents that pass the filter, in scan order.
pub(crate) type ScanSink<'k, 's, S> =
    dyn FnMut(&mut Evaluator<'s, S>, Value, usize) -> Result<Flow, Error> + 'k;

impl<'n> DocumentScan<'n> {
    /// The scan `node` is, when it is `*` or `*[predicate]`.
    pub(crate) fn of(node: &'n Node) -> Option<Self> {
        match &node.kind {
            NodeKind::Everything => Some(Self { predicate: None }),
            NodeKind::Filter { base, predicate } if matches!(base.kind, NodeKind::Everything) => {
                Some(Self {
                    predicate: Some(predicate),
                })
            }
            _ => None,
        }
    }

    /// The request for this scan in `order`, limited to `slice` (positions
    /// of the filtered documents in that order). `O(predicate)`.
    pub(crate) fn request(
        self,
        params: &BoundParams,
        sanity: Option<&SanityScope>,
        order: Vec<OrderKey>,
        slice: Option<Slice>,
    ) -> ScanRequest {
        let (constraints, residual) = self.predicate.map_or_else(
            || (Vec::new(), Residual::None),
            |p| implied(p, params, sanity),
        );
        ScanRequest {
            constraints,
            residual,
            order,
            slice,
        }
    }

    /// Streams the documents of `request` that pass the filter to `sink`
    /// until it breaks; returns the position after the last one passed (a
    /// slice the source applied starts at its first position).
    pub(crate) fn stream<'s, S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'s, S>,
        request: &ScanRequest,
        scope: &Scope<'_>,
        sink: &mut ScanSink<'_, 's, S>,
    ) -> Result<usize, Error> {
        let scan = Self::open(ev, request)?;
        self.feed(ev, scan, request.slice, scope, sink)
    }

    /// Asks the source for `request`: a step.
    pub(crate) fn open<'s, S: DocumentSource + ?Sized>(
        ev: &mut Evaluator<'s, S>,
        request: &ScanRequest,
    ) -> Result<Scan<'s>, Error> {
        ev.tick()?;
        Ok(ev.source().scan(request)?)
    }

    /// [`stream`](Self::stream) of an opened `scan` of a request for
    /// `slice`.
    pub(crate) fn feed<'s, S: DocumentSource + ?Sized>(
        self,
        ev: &mut Evaluator<'s, S>,
        scan: Scan<'s>,
        slice: Option<Slice>,
        scope: &Scope<'_>,
        sink: &mut ScanSink<'_, 's, S>,
    ) -> Result<usize, Error> {
        let frame = self.predicate.map(|_| ev.join().next_frame());
        let mut position = match slice {
            Some(slice) if scan.guarantee.sliced() => {
                // The source skipped the slice's first positions: a read
                // each, charged once, so the step budget bounds its work
                // as it bounds the unpushed scan's (SEC-15).
                ev.visit(slice.start)?;
                slice.start
            }
            _ => 0,
        };
        for document in scan.docs {
            let document = document?;
            ev.tick()?;
            if let (Some(predicate), Some(frame)) = (self.predicate, frame)
                && !ev.condition(predicate, &scope.framed(&document, frame))?
            {
                continue;
            }
            let flow = sink(ev, document, position)?;
            position = position.saturating_add(1);
            if flow.is_break() {
                break;
            }
        }
        Ok(position)
    }
}

/// The slice of positions `start..end` as a request a source may push;
/// `None` when `start > end` (nothing to push).
pub(crate) fn slice(start: usize, end: usize) -> Option<Slice> {
    (start <= end).then_some(Slice { start, end })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::DocumentScan;
    use crate::eval::{Budget, EvalContext, SanityScope};
    use crate::ir::{Node, NodeKind};
    use crate::lower::bind;
    use crate::source::{AttrPath, CompareOp, Constraint, Residual, Scalar, ScanRequest};
    use crate::value::{DateTime, Key};
    use crate::{Params, parse};

    /// The request `*[…]` in `query` makes, after binding `params`.
    fn request(query: &str, params: serde_json::Value) -> ScanRequest {
        let parsed = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params = serde_json::from_value::<Params>(params).unwrap_or_else(|e| panic!("{e}"));
        let mut budget = Budget::new(cx.limits);
        let bound = bind(parsed.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
        let scan = find(&bound.ir.root).unwrap_or_else(|| panic!("{query}: no scan"));
        scan.request(&bound.params, cx.sanity.as_ref(), Vec::new(), None)
    }

    fn find(node: &Node) -> Option<DocumentScan<'_>> {
        if let Some(scan) = DocumentScan::of(node) {
            return Some(scan);
        }
        match &node.kind {
            NodeKind::Slice { base, .. }
            | NodeKind::Projection { base, .. }
            | NodeKind::Map { base, .. }
            | NodeKind::AttributeAccess { base, .. }
            | NodeKind::ElementAccess { base, .. }
            | NodeKind::Pipe { base, .. } => find(base),
            _ => None,
        }
    }

    fn eq(key: &str, value: &str) -> Constraint {
        Constraint::Compare {
            path: AttrPath::new(vec![Key::from(key)]),
            op: CompareOp::Eq,
            value: Scalar::String(value.into()),
        }
    }

    #[test]
    fn plain_filters_are_exact() {
        let found = request("*[_type == 'author' && 'x' == slug.current]", json!({}));
        let slug = Constraint::Compare {
            path: AttrPath::new(vec![Key::from("slug"), Key::from("current")]),
            op: CompareOp::Eq,
            value: Scalar::String("x".into()),
        };
        assert_eq!(found.constraints, [eq("_type", "author"), slug]);
        assert_eq!(found.residual, Residual::None);
    }

    #[test]
    fn an_or_with_a_match_all_side_is_exact() {
        let query = "*[_type == $t && ([@, _id] match text::query($q) || references($r))]";
        let found = request(query, json!({"t": "author", "q": "*", "r": "x"}));
        assert_eq!(found.constraints, [eq("_type", "author")]);
        assert_eq!(found.residual, Residual::None);
        let found = request(query, json!({"t": "author", "q": "ada*", "r": "x"}));
        assert_eq!(found.constraints, [eq("_type", "author")]);
        assert_eq!(
            found.residual,
            Residual::Some,
            "a real search stays a residual"
        );
    }

    #[test]
    fn untranslatable_parts_are_residual() {
        for query in [
            "*[references(a)]",
            "*[count(tags) > 1]",
            "*[a == b]",
            "*[a > dateTime('2020-01-01T00:00:00Z')]",
            "*[!(a == 1 || references(a))]",
            "*[title match 'x']",
            "*[sanity::versionOf('x')]",
        ] {
            assert_eq!(
                request(query, json!({})).residual,
                Residual::Some,
                "{query}"
            );
        }
    }

    #[test]
    fn references_to_constant_ids_translate() {
        for (query, ids) in [
            ("*[references('x')]", &["x"][..]),
            ("*[references($ids, 'z', 1)]", &["x", "y", "z"]),
        ] {
            let found = request(query, json!({"ids": ["x", null, "y"]}));
            let ids = ids.iter().map(|id| Arc::from(*id)).collect();
            assert_eq!(found.residual, Residual::None, "{query}");
            assert_eq!(found.constraints, [Constraint::References(ids)], "{query}");
        }
        // No id is a string: no document matches.
        let found = request("*[references([])]", json!({}));
        assert_eq!(found.constraints, [Constraint::Or(Vec::new())]);
    }

    #[test]
    fn membership_ids_paths_and_negation_translate() {
        let found = request(
            "*[_id in ['a', 'b'] && _id in path('drafts.**') && !(n in [1, null]) && defined(x)]",
            json!({}),
        );
        assert_eq!(found.residual, Residual::None);
        assert_eq!(found.constraints.len(), 4);
        assert!(matches!(found.constraints[0], Constraint::IdIn(_)));
        assert!(matches!(found.constraints[1], Constraint::IdMatches(_)));
        assert!(matches!(found.constraints[2], Constraint::Not(_)));
        assert!(matches!(found.constraints[3], Constraint::Defined(_)));
        assert_eq!(request("*[true]", json!({})).constraints, []);
        assert_eq!(request("*", json!({})), ScanRequest::everything());
    }

    #[test]
    fn sanity_scope_predicates_fold_to_exact_constraints() {
        let scoped = |query: &str, project: &str, dataset: &str| {
            let parsed = parse(query).unwrap();
            let mut cx = EvalContext::new(DateTime::EPOCH);
            cx.sanity = Some(SanityScope {
                project_id: project.into(),
                dataset: dataset.into(),
            });
            let mut budget = Budget::new(cx.limits);
            let bound = bind(parsed.ir(), &cx, &mut budget).unwrap();
            let scan = find(&bound.ir.root).unwrap();
            scan.request(&bound.params, cx.sanity.as_ref(), Vec::new(), None)
        };

        // Matching dataset/project folds to always-true (no constraints, no residual).
        let ok_ds = scoped(r#"*[sanity::dataset() == "d1"]"#, "p1", "d1");
        assert_eq!(ok_ds.residual, Residual::None);
        assert_eq!(ok_ds.constraints, []);

        let ok_proj = scoped(r#"*[sanity::projectId() == "p1"]"#, "p1", "d1");
        assert_eq!(ok_proj.residual, Residual::None);
        assert_eq!(ok_proj.constraints, []);

        // Non-matching dataset/project folds to always-false (`Or([])`, no residual).
        let bad_ds = scoped(r#"*[sanity::dataset() == "d1"]"#, "p1", "d2");
        assert_eq!(bad_ds.residual, Residual::None);
        assert_eq!(bad_ds.constraints, vec![Constraint::Or(Vec::new())]);

        let bad_proj = scoped(r#"*[sanity::projectId() == "p2"]"#, "p1", "d1");
        assert_eq!(bad_proj.residual, Residual::None);
        assert_eq!(bad_proj.constraints, vec![Constraint::Or(Vec::new())]);

        // `in` and `!=` against constant lists/strings fold accurately.
        let in_list = scoped(r#"*[sanity::dataset() in ["d1", "d3"]]"#, "p1", "d2");
        assert_eq!(in_list.residual, Residual::None);
        assert_eq!(in_list.constraints, vec![Constraint::Or(Vec::new())]);

        let ne_ds = scoped(r#"*[sanity::dataset() != "d1"]"#, "p1", "d2");
        assert_eq!(ne_ds.residual, Residual::None);
        assert_eq!(ne_ds.constraints, []);

        // Undefined/null result (`sanity::dataset() < 5`) stays residual, never false.
        let null_cmp = scoped("*[sanity::dataset() < 5]", "p1", "d1");
        assert_eq!(null_cmp.residual, Residual::Some);

        // Comparing an attribute to `sanity::dataset()` pushes down as scalar equality.
        let attr_cmp = scoped("*[ds == sanity::dataset()]", "p1", "d1");
        assert_eq!(attr_cmp.residual, Residual::None);
        assert_eq!(attr_cmp.constraints, vec![eq("ds", "d1")]);

        // Without a scope (`None`), `sanity::dataset()` evaluates to `null`, so `== "d1"` is false.
        let no_scope = request(r#"*[sanity::dataset() == "d1"]"#, json!({}));
        assert_eq!(no_scope.residual, Residual::None);
        assert_eq!(no_scope.constraints, vec![Constraint::Or(Vec::new())]);

        // Calls with arguments stay residual (not folded as zero-arg).
        let with_args = scoped(r#"*[sanity::dataset(1) == "d1"]"#, "p1", "d1");
        assert_eq!(with_args.residual, Residual::Some);
    }
}
