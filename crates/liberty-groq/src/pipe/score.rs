//! `| score(…)`: relevance per element, `boost()` included (GROQ spec §12
//! `score()`, groq-js `scoring.ts` and `pipeFunctions.ts:99-152`).
//!
//! Lowering never folds a node this module scores structurally
//! ([`scored`](super::scored)): `true && true` scores 2, as in groq-js.
//!
//! unverified: `_score` starts at 0 as in groq-js; the spec says 1.0. The
//! suite cannot tell (it compares ranks), clients can (M1b plan, open
//! question 3). An existing numeric `_score` is the start value instead.
//!
//! A materialisation point: objects are collected with their scores and
//! sorted by `_score` descending with a stable sort (`O(n log n)`); other
//! elements are dropped. Each argument is scored once per element.

use std::cmp::Ordering;

use super::PipeArg;
use super::{Scored, scored};
use crate::Error;
use crate::eval::{Consumer, Evaluator, Flow, Scope};
use crate::ir::Node;
use crate::semantics::{MatchPattern, MatchRules, Meter, Work};
use crate::source::DocumentSource;
use crate::syntax::Span;
use crate::value::{Container, Key, Value};

/// BM25's term-frequency saturation `k` (groq-js `scoring.ts:14`).
const BM25_K: f64 = 1.2;

/// The attribute `score()` writes.
const SCORE: &str = "_score";

/// `base | score(args)`: null unless `base` is an array.
pub(crate) fn score<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    args: &[PipeArg],
    scope: &Scope<'_>,
    _span: Span,
) -> Result<Value, Error> {
    let mut scorer = Scorer::new(args);
    let mut scored: Vec<(f64, Value)> = Vec::new();
    let mut add = |ev: &mut Evaluator<'_, S>, item: Value| {
        if let Some(entry) = scorer.score(ev, &item, scope)? {
            scored.push(entry);
        }
        Ok(Flow::Continue(()))
    };
    let is_array = ev.each(base, scope, &mut add, Consumer::Whole)?;
    if !is_array {
        return Ok(Value::Null);
    }
    rank(&mut scored);
    Ok(Value::array(
        scored.into_iter().map(|(_, item)| item).collect::<Vec<_>>(),
    ))
}

/// Scores the elements of one `| score(args)`, sharing the written key and
/// the scratch space across them.
pub(crate) struct Scorer<'a> {
    args: &'a [PipeArg],
    key: Key,
    scratch: Scratch,
}

impl<'a> Scorer<'a> {
    pub(crate) fn new(args: &'a [PipeArg]) -> Self {
        Self {
            args,
            key: Key::from(SCORE),
            scratch: Scratch::default(),
        }
    }

    /// `item`'s score and `item` with `_score` set to it, an output; `None`
    /// when `item` is not an object (dropped). Each argument is scored with
    /// `@` = `item` in `scope`, starting from an existing numeric `_score`.
    pub(crate) fn score<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        item: &Value,
        scope: &Scope<'_>,
    ) -> Result<Option<(f64, Value)>, Error> {
        let Value::Object(attributes) = item else {
            return Ok(None);
        };
        ev.output(1)?;
        let inner = scope.nested(item);
        let mut total = attributes
            .get(SCORE)
            .and_then(Value::as_number)
            .unwrap_or(0.0);
        for arg in self.args {
            total += predicate_score(ev, arg.node(), &inner, &mut self.scratch)?;
        }
        // Copied to set `_score`: charged as a splat is.
        ev.visit(attributes.len())?;
        ev.container(Container::Object)?;
        ev.attributes(attributes.len())?;
        let mut attributes = (**attributes).clone();
        attributes.insert(self.key.clone(), Value::number(total));
        Ok(Some((total, Value::object(attributes))))
    }
}

/// Orders scored elements by score, highest first, keeping the order of
/// equal scores (`(a, b) => b._score - a._score`, a stable sort). A score
/// is never NaN (predicate scores are finite; overflow gives infinity,
/// which `Value::number` stores as null, a documented divergence). `Equal`
/// for incomparable values only keeps the comparator total. `O(n log n)`.
pub(crate) fn rank<T>(scored: &mut [(f64, T)]) {
    scored.sort_by(|(a, _), (b, _)| b.partial_cmp(a).unwrap_or(Ordering::Equal));
}

/// Scratch space for scoring `match`, reused across elements.
#[derive(Default)]
pub(crate) struct Scratch {
    counts: Vec<u32>,
    tokens: Vec<u16>,
}

/// The score of one `score()` argument for the element in `scope`
/// (groq-js `evaluateScoreSync`): `match` scores BM25 term frequencies,
/// `||` sums, `&&` sums unless a side is 0, `boost(e, n)` adds `n` to a
/// positive score of `e`; anything else is 1 when it is `true`, else 0.
/// Both sides of `||` and `&&` are always scored.
pub(crate) fn predicate_score<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    scope: &Scope<'_>,
    scratch: &mut Scratch,
) -> Result<f64, Error> {
    ev.tick()?;
    match scored(node) {
        None => Ok(if ev.condition(node, scope)? { 1.0 } else { 0.0 }),
        Some(Scored::Match {
            text,
            pattern,
            compiled,
            rules,
        }) => match_score(
            ev,
            (text, pattern, compiled.as_ref(), rules),
            scope,
            scratch,
        ),
        Some(Scored::Boost { inner, amount }) => boost_score(ev, (inner, amount), scope, scratch),
        // `||`: the sum of both scores.
        Some(Scored::Or(left, right)) => {
            let (left, right) = both_scores(ev, (left, right), scope, scratch)?;
            Ok(left + right)
        }
        // `&&`: the sum of both scores unless either is 0.
        Some(Scored::And(left, right)) => {
            let (left, right) = both_scores(ev, (left, right), scope, scratch)?;
            Ok(if left == 0.0 || right == 0.0 {
                0.0
            } else {
                left + right
            })
        }
    }
}

/// `text match pattern`: the BM25 score of the text's tokens, 0 when the
/// pattern is not a valid one. A constant pattern was compiled at lowering.
fn match_score<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (text, pattern, compiled, rules): (&Node, &Node, Option<&MatchPattern>, MatchRules),
    scope: &Scope<'_>,
    scratch: &mut Scratch,
) -> Result<f64, Error> {
    let text = ev.eval(text, scope)?;
    let built;
    let pattern = if let Some(compiled) = compiled.or_else(|| ev.param_match(pattern, rules)) {
        Some(compiled)
    } else {
        let pattern = ev.eval(pattern, scope)?;
        built = MatchPattern::compile_metered(&pattern, rules, &mut ev.meter())?;
        built.as_ref()
    };
    match pattern {
        Some(pattern) => bm25(pattern, &text, scratch, &mut ev.meter()),
        None => Ok(0.0),
    }
}

/// `boost(inner, amount)`: `amount` added to a positive score of `inner`,
/// else 0.
fn boost_score<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (inner, boost): (&Node, &Node),
    scope: &Scope<'_>,
    scratch: &mut Scratch,
) -> Result<f64, Error> {
    let inner = predicate_score(ev, inner, scope, scratch)?;
    match ev.eval(boost, scope)? {
        Value::Number(boost) if inner > 0.0 => Ok(inner + boost),
        _ => Ok(0.0),
    }
}

/// The scores of both sides of `&&` or `||`; both are always scored.
fn both_scores<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (left, right): (&Node, &Node),
    scope: &Scope<'_>,
    scratch: &mut Scratch,
) -> Result<(f64, f64), Error> {
    let left = predicate_score(ev, left, scope, scratch)?;
    Ok((left, predicate_score(ev, right, scope, scratch)?))
}

/// `Σ f·(k+1)/(f+k)` over the pattern's terms, `f` the number of the text's
/// tokens the term matches (groq-js `scoring.ts:102-128`). No terms or no
/// tokens score 0.
/// Its work is paid to `work` as it runs (SEC-15).
fn bm25<M: Meter>(
    pattern: &MatchPattern,
    text: &Value,
    scratch: &mut Scratch,
    work: &mut Work<M>,
) -> Result<f64, M::Stop> {
    Ok(pattern
        .term_frequencies(text, &mut scratch.counts, &mut scratch.tokens, work)?
        .iter()
        .map(|&freq| {
            let freq = f64::from(freq);
            freq * (BM25_K + 1.0) / (freq + BM25_K)
        })
        .sum())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Scratch, predicate_score};
    use crate::eval::{EvalContext, Evaluator, Scope};
    use crate::ir::NodeKind;
    use crate::parse;
    use crate::source::MemorySource;
    use crate::value::{DateTime, Value};

    /// Scores the single argument of `[] | score(<predicate>)` with `@` =
    /// `this`.
    fn score_of(predicate: &str, this: &serde_json::Value) -> f64 {
        let query = parse(&format!("[] | score({predicate})")).unwrap_or_else(|e| panic!("{e}"));
        let NodeKind::Pipe { args, .. } = &query.ir().root.kind else {
            panic!("not a pipe: {:?}", query.ir().root);
        };
        let node = args[0].node();
        let source = MemorySource::default();
        let cx = EvalContext::new(DateTime::EPOCH);
        let mut ev = Evaluator::new(&source, &cx);
        let this = Value::from(this.clone());
        predicate_score(&mut ev, node, &Scope::root(&this), &mut Scratch::default())
            .unwrap_or_else(|e| panic!("{predicate}: {e}"))
    }

    fn bm25(freq: f64) -> f64 {
        freq * 2.2 / (freq + 1.2)
    }

    #[test]
    fn match_scores_term_frequencies() {
        let text = json!("foo bar foo FOO-baz");
        assert!((score_of("@ match 'foo'", &text) - bm25(3.0)).abs() < 1e-12);
        assert!((score_of("@ match 'foo bar'", &text) - bm25(3.0) - bm25(1.0)).abs() < 1e-12);
        assert!((score_of("@ match 'bar qux'", &text) - bm25(1.0)).abs() < 1e-12);
        assert!((score_of("@ match 'ba*'", &text) - bm25(2.0)).abs() < 1e-12);
        let array = json!(["foo", 1, "foo bar"]);
        assert!((score_of("@ match ['foo', 'bar']", &array) - bm25(2.0) - bm25(1.0)).abs() < 1e-12);
    }

    #[test]
    fn match_without_terms_or_tokens_scores_zero() {
        let text = json!("foo");
        assert_eq!(score_of("@ match ''", &text), 0.0);
        assert_eq!(score_of("@ match ['foo', 1]", &text), 0.0);
        assert_eq!(score_of("@ match 1", &text), 0.0);
        assert_eq!(score_of("@ match 'foo'", &json!(1)), 0.0);
        assert_eq!(score_of("@ match 'foo'", &json!("")), 0.0);
    }

    #[test]
    fn operators_combine_scores() {
        let text = json!("foo bar");
        let one = bm25(1.0);
        assert!((score_of("@ match 'foo' || @ match 'bar'", &text) - 2.0 * one).abs() < 1e-12);
        assert!((score_of("@ match 'foo' && @ match 'bar'", &text) - 2.0 * one).abs() < 1e-12);
        assert_eq!(score_of("@ match 'foo' && @ match 'qux'", &text), 0.0);
        assert!((score_of("@ match 'foo' || @ == 'x'", &text) - one).abs() < 1e-12);
        assert!((score_of("boost(@ match 'foo', 3)", &text) - one - 3.0).abs() < 1e-12);
        assert_eq!(score_of("boost(@ match 'qux', 3)", &text), 0.0);
        assert_eq!(score_of("@ == 'foo bar'", &text), 1.0);
        assert_eq!(score_of("@ == 'x'", &text), 0.0);
    }
}
