//! The evaluate entry points: bind parameters, then walk the IR over a
//! document source.

use crate::eval::{Budget, EvalContext, Evaluator, Scope};
use crate::source::DocumentSource;
use crate::source_map::{SourceMap, SourceMapMode};
use crate::value::Value;
use crate::{Error, lower, source_map};

use super::parsed::Query;

/// What one successful evaluation spent, read from its budget when it
/// ends: no clock, no allocation, nothing counted twice. A failed
/// evaluation reports nothing (its error says which limit it hit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EvalReport {
    /// Evaluation steps charged to the query's budget: compiling's folds,
    /// binding and the evaluation (`QueryLimits::max_steps` bounds it).
    pub steps: u64,
}

/// Evaluates `query` against the documents of `source`: binds
/// `cx.params` (parameter-dependent validation fails here), then evaluates.
pub fn evaluate<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
) -> Result<Value, Error> {
    evaluate_reported(query, source, cx).map(|(value, _)| value)
}

/// [`evaluate`], also reporting what the evaluation spent ([`EvalReport`]).
/// The same walk: the report is read off the budget it charged anyway.
pub fn evaluate_reported<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
) -> Result<(Value, EvalReport), Error> {
    evaluate_at_reported(query, source, cx, &Value::Null)
}

/// [`evaluate`] with `root` as `@` at the top level (groq-js's `root`
/// option): a filter or projection applied to one document, as a webhook
/// rule is. Folding never reads `@`, so one parsed query serves any root.
pub fn evaluate_at<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
    root: &Value,
) -> Result<Value, Error> {
    evaluate_at_reported(query, source, cx, root).map(|(value, _)| value)
}

fn evaluate_at_reported<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
    root: &Value,
) -> Result<(Value, EvalReport), Error> {
    // One budget for compiling's folds, binding's and the evaluation.
    let mut budget = Budget::resume(cx.limits, query.folded)?;
    let bound = lower::bind(&query.ir, cx, &mut budget)?;
    let mut evaluator = Evaluator::with_params(source, cx, budget, &bound.params);
    let value = evaluator.eval(&bound.ir.root, &Scope::root(root))?;
    Ok((value, evaluator.report()))
}

/// Evaluates `query` against `source` and collects a Content Source Map
/// describing the document provenance of values in the result.
///
/// Normal queries that do not request a source map call [`evaluate`] directly
/// and pay zero provenance overhead.
pub fn evaluate_with_source_map<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
    mode: SourceMapMode,
) -> Result<(Value, SourceMap), Error> {
    evaluate_with_source_map_reported(query, source, cx, mode).map(|(value, map, _)| (value, map))
}

/// [`evaluate_with_source_map`], also reporting what the evaluation spent
/// ([`EvalReport`]), read off the same budget.
pub fn evaluate_with_source_map_reported<S: DocumentSource + ?Sized>(
    query: &Query,
    source: &S,
    cx: &EvalContext,
    mode: SourceMapMode,
) -> Result<(Value, SourceMap, EvalReport), Error> {
    let mut budget = Budget::resume(cx.limits, query.folded)?;
    let bound = lower::bind(&query.ir, cx, &mut budget)?;
    source_map::run(&bound.ir, &bound.params, source, cx, budget, mode)
}

#[cfg(test)]
mod tests {
    use super::{evaluate, evaluate_reported, evaluate_with_source_map_reported};
    use crate::eval::EvalContext;
    use crate::query::parse;
    use crate::source::MemorySource;
    use crate::source_map::SourceMapMode;
    use crate::value::DateTime;

    #[test]
    fn evaluates_constant_queries() {
        let query = parse("1 + 2").unwrap_or_else(|e| panic!("{e}"));
        let cx = EvalContext::new(DateTime::EPOCH);
        let value = evaluate(&query, &MemorySource::default(), &cx);
        assert_eq!(value.ok().map(|v| v.to_json()), Some(serde_json::json!(3)));
    }

    #[test]
    fn reports_the_steps_its_budget_charged_on_both_paths() {
        let cx = EvalContext::new(DateTime::EPOCH);
        let source = MemorySource::default();
        let small = parse("[1, 2][@ > 1]").unwrap_or_else(|e| panic!("{e}"));
        let large = parse("[1, 2, 3, 4, 5, 6][@ > 1]").unwrap_or_else(|e| panic!("{e}"));
        let (value, report) =
            evaluate_reported(&small, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(value.to_json(), serde_json::json!([2]));
        assert!(report.steps > 0, "{report:?}");
        let (_, larger) = evaluate_reported(&large, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
        assert!(larger.steps > report.steps, "{larger:?} vs {report:?}");
        let (mapped, _, mapped_report) =
            evaluate_with_source_map_reported(&small, &source, &cx, SourceMapMode::Index)
                .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(mapped, value);
        assert!(mapped_report.steps >= report.steps, "{mapped_report:?}");
    }
}
