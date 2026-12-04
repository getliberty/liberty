//! [`DeltaPredicate`]: whether a changed document passes a filter.

use std::sync::Arc;

use crate::error::Error;
use crate::eval::EvalContext;
use crate::query::{Query, evaluate, evaluate_at};
use crate::source::{DocumentSource, Probe, ScanRequest};
use crate::value::Value;

/// Why a selection fails that reads a document besides the changed one.
const OTHER_DOCUMENT: &str = "a listener filter cannot dereference (`->`) other documents";

/// A filter over one changed document, compiled in `Mode::Delta`.
#[derive(Debug, Clone)]
pub enum DeltaPredicate {
    /// A query that selects documents with one `*[P]` (a listener's):
    /// `*` is the changed document alone, and it passes when the result is
    /// not empty (not `[]`, not `null`). Projections, order and slices
    /// select nothing.
    Selection(Arc<Query>),
    /// An expression `P` evaluated with the changed document as `@` (a
    /// webhook's filter, groq-js's `root`): it passes when `P` is `true`.
    Expression(Arc<Query>),
}

impl DeltaPredicate {
    /// The compiled query.
    pub fn query(&self) -> &Arc<Query> {
        match self {
            Self::Selection(query) | Self::Expression(query) => query,
        }
    }

    /// The scan of `*` the filter asks for under `cx`
    /// (`DeltaContext::compiling`) when it asks for exactly one (`None`:
    /// none, or more): its pushdown ([`Probe::single_scan`]). One
    /// evaluation over no documents.
    pub fn scan(&self, cx: &EvalContext) -> Result<Option<ScanRequest>, Error> {
        Probe::single_scan(self.query(), cx, OTHER_DOCUMENT)
    }

    /// Whether `doc` passes under `cx` (`DeltaContext::at`). `others`
    /// serves an expression's `*` and `->`; a selection reads `doc` alone
    /// and fails on any other read. One evaluation.
    pub fn test<S: DocumentSource + ?Sized>(
        &self,
        doc: &Value,
        others: &S,
        cx: &EvalContext,
    ) -> Result<bool, Error> {
        Ok(match self {
            Self::Selection(query) => {
                match evaluate(query, &Probe::serving(doc, OTHER_DOCUMENT), cx)? {
                    Value::Array(items) => !items.is_empty(),
                    Value::Null => false,
                    _ => true,
                }
            }
            Self::Expression(query) => evaluate_at(query, others, cx, doc)? == Value::Bool(true),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::DeltaPredicate;
    use crate::delta::DeltaContext;
    use crate::query::{Mode, ParseOptions, parse_with};
    use crate::source::MemorySource;
    use crate::value::{DateTime, Value};

    fn delta(text: &str) -> Arc<crate::Query> {
        let api = liberty_core::api_version!(2025, 2, 19);
        Arc::new(parse_with(text, &ParseOptions::for_api(Mode::Delta, api)).unwrap())
    }

    #[test]
    fn a_selection_and_an_expression_test_the_same_document() {
        let doc = Value::from(json!({"_id": "a", "_type": "post", "n": 2}));
        let before = Value::from(json!({"_id": "a", "_type": "post", "n": 1}));
        let cx = DeltaContext::new(liberty_core::Limits::DEFAULT.query);
        let at = cx.at(DateTime::EPOCH, Some(&before), Some(&doc));
        for (selection, expression, passes) in [
            ("*[_type == 'post']", "_type == 'post'", true),
            ("*[_type == 'page']", "_type == 'page'", false),
            (
                "*[before().n != after().n]",
                "before().n != after().n",
                true,
            ),
            ("*[delta::changedAny(n)]", "delta::changedAny(n)", true),
            ("*[defined(missing)]", "defined(missing)", false),
        ] {
            let selected = DeltaPredicate::Selection(delta(selection));
            let held = DeltaPredicate::Expression(delta(expression));
            assert_eq!(
                selected.test(&doc, &MemorySource::default(), &at).unwrap(),
                passes
            );
            assert_eq!(
                held.test(&doc, &MemorySource::default(), &at).unwrap(),
                passes
            );
        }
    }

    /// An expression passes only on `true`; a selection on a non-empty
    /// result.
    #[test]
    fn an_expression_is_strict_and_a_selection_is_not() {
        let doc = Value::from(json!({"_id": "a", "n": 2}));
        let cx = DeltaContext::new(liberty_core::Limits::DEFAULT.query).compiling();
        let truthy = DeltaPredicate::Expression(delta("n"));
        assert!(!truthy.test(&doc, &MemorySource::default(), &cx).unwrap());
        let projected = DeltaPredicate::Selection(delta("*[n == 2]{n}"));
        assert!(projected.test(&doc, &MemorySource::default(), &cx).unwrap());
    }
}
