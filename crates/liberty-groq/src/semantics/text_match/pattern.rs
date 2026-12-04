//! A compiled right-hand side of `match`: the terms of a pattern, or a
//! `text::query` (`semantics::text_query`), and the scans that test a
//! subject against it.

use std::ops::ControlFlow;

use super::rules::MatchRules;
use crate::semantics::match_terms::{LongTerms, Term, Token, analyze_pattern, for_each_token};
use crate::semantics::meter::{Free, Meter, Work};
use crate::semantics::text_query::TextQuery;
use crate::value::Value;

/// A compiled right-hand side of `match`, built once and reused across
/// documents (for example when the pattern is a literal or parameter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchPattern {
    compiled: Compiled,
}

/// What a pattern compiled to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Compiled {
    /// A plain pattern: every term must match a token.
    Terms(Box<[Term]>),
    /// `text::query(…)` (`semantics::text_query`).
    Text(TextQuery),
}

/// Terms checked per pass over the text: one bit each in a `u64`.
const TERMS_PER_PASS: usize = 64;

impl MatchPattern {
    /// Compiles a pattern value: a string, or an array whose elements are all
    /// strings. `None` for anything else, which never matches.
    pub fn new(pattern: &Value) -> Option<Self> {
        Self::compile(pattern, MatchRules::Modern)
    }

    /// [`new`](Self::new) under `rules`.
    pub(crate) fn compile(pattern: &Value, rules: MatchRules) -> Option<Self> {
        let long = match rules {
            MatchRules::Modern => LongTerms::Truncate,
            MatchRules::Legacy => LongTerms::Drop,
            MatchRules::TextQuery => {
                return pattern.as_str().map(|text| Self {
                    compiled: Compiled::Text(TextQuery::parse(text)),
                });
            }
        };
        let mut terms = Vec::new();
        match pattern {
            Value::String(text) => analyze_pattern(text, long, &mut terms),
            Value::Array(items) => {
                for item in items.iter() {
                    analyze_pattern(item.as_str()?, long, &mut terms);
                }
            }
            _ => return None,
        }
        Some(Self {
            compiled: Compiled::Terms(terms.into()),
        })
    }

    /// [`compile`](Self::compile), paid for first: a unit of work per byte
    /// of pattern text it analyses and per element of an array pattern
    /// (SEC-15), since a pattern that is not constant is compiled again for
    /// every element. `O(elements)` to measure.
    pub(crate) fn compile_metered<M: Meter>(
        pattern: &Value,
        rules: MatchRules,
        work: &mut Work<M>,
    ) -> Result<Option<Self>, M::Stop> {
        let bytes = match pattern {
            Value::String(text) => text.len(),
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::len)
                .fold(0, usize::saturating_add),
            _ => 0,
        };
        work.add((bytes as u64).saturating_add(elements(pattern)))?;
        work.settle()?;
        Ok(Self::compile(pattern, rules))
    }

    /// Whether every term matches some token of `subject`: a string, or the
    /// strings of an array (other elements are ignored). A pattern without
    /// terms, or a subject without tokens, never matches.
    pub fn matches(&self, subject: &Value) -> bool {
        let Ok(matched) = self.matches_metered(subject, &mut Work::new(Free));
        matched
    }

    /// Whether the pattern matches every subject, null included (a
    /// `text::query` without clauses: `""`, `*`). `O(1)`.
    pub(crate) fn matches_everything(&self) -> bool {
        matches!(&self.compiled, Compiled::Text(query) if query.matches_everything())
    }

    /// [`matches`](Self::matches), paying its work to `work` as it runs
    /// (SEC-15): a unit per byte of text scanned and per comparison of a
    /// term with a token. `O(text × terms)`, `O(text × term)` per term at
    /// worst.
    pub(crate) fn matches_metered<M: Meter>(
        &self,
        subject: &Value,
        work: &mut Work<M>,
    ) -> Result<bool, M::Stop> {
        let mut buffer = Vec::new();
        let terms = match &self.compiled {
            Compiled::Terms(terms) => terms,
            Compiled::Text(query) => return query.matches_metered(subject, &mut buffer, work),
        };
        let mut matched = !terms.is_empty();
        for terms in terms.chunks(TERMS_PER_PASS) {
            if !all_terms_found(terms, subject, &mut buffer, work)? {
                matched = false;
                break;
            }
        }
        work.settle()?;
        Ok(matched)
    }

    /// For each term in order, how many tokens of `subject` it matches
    /// (`score()` relevance, groq-js `scoring.ts` `processMatchScore`).
    /// Tokens come from the same tokenizer as [`matches`](Self::matches);
    /// `counts` and `buffer` are scratch space reused between calls. Work
    /// is paid to `work` as in [`matches_metered`](Self::matches_metered).
    /// `O(tokens × terms)`.
    pub(crate) fn term_frequencies<'c, M: Meter>(
        &self,
        subject: &Value,
        counts: &'c mut Vec<u32>,
        buffer: &mut Vec<u16>,
        work: &mut Work<M>,
    ) -> Result<&'c [u32], M::Stop> {
        let terms = match &self.compiled {
            Compiled::Terms(terms) => terms,
            Compiled::Text(query) => {
                query.frequencies(subject, counts, buffer, work)?;
                return Ok(counts);
            }
        };
        counts.clear();
        counts.resize(terms.len(), 0);
        // Walking an array subject: a unit per element.
        work.add(elements(subject))?;
        let mut visit = |token: Token<'_>| {
            for (count, term) in counts.iter_mut().zip(terms.iter()) {
                match term.matches(token, work) {
                    Ok(matched) => *count += u32::from(matched),
                    Err(stop) => return ControlFlow::Break(stop),
                }
            }
            ControlFlow::Continue(())
        };
        let scan = each_text(subject, |text| for_each_token(text, buffer, &mut visit));
        if let ControlFlow::Break(stop) = scan {
            return Err(stop);
        }
        work.settle()?;
        Ok(counts)
    }
}

/// Units of work walking `value` costs when it is an array: one per
/// element. `O(1)`.
pub(super) fn elements(value: &Value) -> u64 {
    value.as_array().map_or(0, |items| items.len() as u64)
}

/// Calls `scan` with the text of `subject`: a string, or each string of an
/// array, until it breaks.
fn each_text<B>(subject: &Value, mut scan: impl FnMut(&str) -> ControlFlow<B>) -> ControlFlow<B> {
    match subject {
        Value::String(text) => scan(text),
        Value::Array(items) => items.iter().filter_map(Value::as_str).try_for_each(scan),
        _ => ControlFlow::Continue(()),
    }
}

/// Scans the subject's tokens until every one of `terms` (at most 64) has
/// matched one, paying a unit per byte scanned and per comparison.
fn all_terms_found<M: Meter>(
    terms: &[Term],
    subject: &Value,
    buffer: &mut Vec<u16>,
    work: &mut Work<M>,
) -> Result<bool, M::Stop> {
    /// Why the scan stopped early.
    enum Stopped<S> {
        AllFound,
        Meter(S),
    }
    // Each pass walks an array subject: a unit per element.
    work.add(elements(subject))?;
    let all = u64::MAX >> (TERMS_PER_PASS - terms.len());
    let mut found = 0u64;
    let scan = each_text(subject, |text| {
        if let Err(stop) = work.add(text.len() as u64) {
            return ControlFlow::Break(Stopped::Meter(stop));
        }
        for_each_token(text, buffer, |token| {
            for (i, term) in terms.iter().enumerate() {
                if found & (1 << i) == 0 {
                    match term.matches(token, work) {
                        Ok(true) => found |= 1 << i,
                        Ok(false) => {}
                        Err(stop) => return ControlFlow::Break(Stopped::Meter(stop)),
                    }
                }
            }
            if found == all {
                ControlFlow::Break(Stopped::AllFound)
            } else {
                ControlFlow::Continue(())
            }
        })
    });
    match scan {
        // The scan breaks exactly when the last missing term is found.
        ControlFlow::Break(Stopped::AllFound) => Ok(true),
        ControlFlow::Break(Stopped::Meter(stop)) => Err(stop),
        ControlFlow::Continue(()) => Ok(false),
    }
}
