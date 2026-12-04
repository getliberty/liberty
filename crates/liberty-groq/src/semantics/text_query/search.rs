//! `subject match text::query(…)` and its `score()` relevance: one pass
//! over the subject's strings, every clause's phrase state advanced per
//! token.
//!
//! The subject is searched as a whole (the reference: an attribute, an
//! array of them, an object "searches all string fields within", `@` the
//! whole document): strings, the elements of arrays and the attribute
//! values of objects, recursively. Attributes whose name starts with `_`
//! (`_id`, `_type`, `_key`, `_ref`, …) are system fields and are not
//! searched inside an object; Studio names `_id` explicitly
//! (`[@, _id] match …`) for that reason. Unverified against the reference
//! until an oracle fixture records it.

use std::ops::ControlFlow;

use super::phrase::advance;
use super::query::{Clause, TextQuery};
use crate::semantics::match_terms::for_each_token;
use crate::semantics::meter::{Meter, Work};
use crate::value::Value;

/// Why a pass over the subject stopped early.
enum Stopped<S> {
    /// An excluded clause occurs.
    Excluded,
    /// Every clause the caller waits for occurred.
    Settled,
    Meter(S),
}

impl TextQuery {
    /// Whether every required clause occurs in `subject` and no excluded
    /// one does. Never null; a query without clauses matches anything.
    /// Work: a unit per value walked and per byte scanned, plus each term
    /// comparison. `O(text × live phrase prefixes)`.
    pub(crate) fn matches_metered<M: Meter>(
        &self,
        subject: &Value,
        buffer: &mut Vec<u16>,
        work: &mut Work<M>,
    ) -> Result<bool, M::Stop> {
        if self.matches_everything() {
            return Ok(true);
        }
        let mut found = vec![false; self.required];
        let mut missing = self.required;
        // Without excluded clauses the pass can stop at the last one found.
        let settles = self.required == self.clauses.len();
        let pass = self.pass(subject, buffer, work, |clause| {
            let Some(seen) = found.get_mut(clause) else {
                return ControlFlow::Break(Stopped::Excluded);
            };
            if !*seen {
                *seen = true;
                missing -= 1;
                if missing == 0 && settles {
                    return ControlFlow::Break(Stopped::Settled);
                }
            }
            ControlFlow::Continue(())
        });
        match pass {
            ControlFlow::Break(Stopped::Excluded) => Ok(false),
            ControlFlow::Break(Stopped::Settled) => Ok(true),
            ControlFlow::Break(Stopped::Meter(stop)) => Err(stop),
            ControlFlow::Continue(()) => Ok(missing == 0),
        }
    }

    /// For `score()`, where the clauses combine with OR (the reference:
    /// "any matching term contributes to the rank"): how often each
    /// required clause occurs in `subject`, into `counts`. An excluded
    /// clause that occurs zeroes every count; a query without required
    /// clauses that excludes nothing counts as one occurrence, so it
    /// scores like a `true` condition. Work as in
    /// [`matches_metered`](Self::matches_metered).
    pub(crate) fn frequencies<M: Meter>(
        &self,
        subject: &Value,
        counts: &mut Vec<u32>,
        buffer: &mut Vec<u16>,
        work: &mut Work<M>,
    ) -> Result<(), M::Stop> {
        counts.clear();
        counts.resize(self.required, 0);
        let pass = self.pass(subject, buffer, work, |clause| {
            match counts.get_mut(clause) {
                Some(count) => {
                    *count += 1;
                    ControlFlow::Continue(())
                }
                None => ControlFlow::Break(Stopped::Excluded),
            }
        });
        match pass {
            ControlFlow::Break(Stopped::Meter(stop)) => return Err(stop),
            ControlFlow::Break(Stopped::Excluded | Stopped::Settled) => counts.fill(0),
            ControlFlow::Continue(()) if self.required == 0 => counts.push(1),
            ControlFlow::Continue(()) => {}
        }
        Ok(())
    }

    /// Calls `hit` with the index of each clause at each token where it
    /// ends, string by string (a phrase never spans two strings), until
    /// `hit` breaks.
    fn pass<M: Meter>(
        &self,
        subject: &Value,
        buffer: &mut Vec<u16>,
        work: &mut Work<M>,
        mut hit: impl FnMut(usize) -> ControlFlow<Stopped<M::Stop>>,
    ) -> ControlFlow<Stopped<M::Stop>> {
        let mut state = vec![0_u64; self.words];
        let flow = each_string(subject, work, &mut |text, work| {
            if let Err(stop) = work.add(text.len() as u64) {
                return ControlFlow::Break(Stopped::Meter(stop));
            }
            state.fill(0);
            for_each_token(text, buffer, |token| {
                // The clauses' states lie end to end and fill `state`.
                let mut rest = state.as_mut_slice();
                for (index, clause) in self.clauses.iter().enumerate() {
                    let len = clause.words().min(rest.len());
                    let (words, tail) = std::mem::take(&mut rest).split_at_mut(len);
                    rest = tail;
                    let Clause::Phrase(terms) = clause else {
                        continue;
                    };
                    match advance(terms, words, token, work) {
                        Ok(true) => hit(index)?,
                        Ok(false) => {}
                        Err(stop) => return ControlFlow::Break(Stopped::Meter(stop)),
                    }
                }
                ControlFlow::Continue(())
            })
        });
        if let ControlFlow::Continue(()) = flow
            && let Err(stop) = work.settle()
        {
            return ControlFlow::Break(Stopped::Meter(stop));
        }
        flow
    }
}

/// Calls `visit` with each string of `value`: itself, the elements of an
/// array and the values of an object's attributes not starting with `_`,
/// recursively, in order. Pays `work` a unit per value walked (strings,
/// containers, numbers, …) and per `_` attribute skipped, so a subject
/// without text costs what walking it does. `O(values)`.
fn each_string<M: Meter>(
    value: &Value,
    work: &mut Work<M>,
    visit: &mut impl FnMut(&str, &mut Work<M>) -> ControlFlow<Stopped<M::Stop>>,
) -> ControlFlow<Stopped<M::Stop>> {
    if let Err(stop) = work.add(1) {
        return ControlFlow::Break(Stopped::Meter(stop));
    }
    match value {
        Value::String(text) => visit(text, work),
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| each_string(item, work, visit)),
        Value::Object(attributes) => attributes.iter().try_for_each(|(key, item)| {
            if !key.as_str().starts_with('_') {
                return each_string(item, work, visit);
            }
            match work.add(1) {
                Ok(()) => ControlFlow::Continue(()),
                Err(stop) => ControlFlow::Break(Stopped::Meter(stop)),
            }
        }),
        _ => ControlFlow::Continue(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::TextQuery;
    use crate::semantics::meter::{Free, Work};
    use crate::value::Value;

    fn matches(query: &str, subject: serde_json::Value) -> bool {
        let Ok(matched) = TextQuery::parse(query).matches_metered(
            &Value::from(subject),
            &mut Vec::new(),
            &mut Work::new(Free),
        );
        matched
    }

    fn counts(query: &str, subject: serde_json::Value) -> Vec<u32> {
        let mut counts = Vec::new();
        let Ok(()) = TextQuery::parse(query).frequencies(
            &Value::from(subject),
            &mut counts,
            &mut Vec::new(),
            &mut Work::new(Free),
        );
        counts
    }

    #[test]
    fn words_must_all_occur_but_may_be_in_different_strings() {
        let book = json!({"title": "Dracula", "details": {"blurb": "Vampires in London"}});
        assert!(matches("dracula", book.clone()));
        assert!(matches("dracula vampires", book.clone()));
        assert!(matches("DRAC* londo*", book.clone()));
        assert!(matches("*cula", book.clone()));
        assert!(!matches("dracula wolves", book));
    }

    #[test]
    fn phrases_stay_within_one_string() {
        let phone = json!(["Google Pixel 9", "pro model"]);
        assert!(matches(r#""Google-Pixel (9)""#, phone.clone()));
        assert!(matches(r#""google pix*""#, phone.clone()));
        assert!(!matches(r#""pixel google""#, phone.clone()));
        assert!(!matches(r#""9 pro""#, phone.clone()));
        assert!(!matches(r#""goo* pixel""#, phone));
    }

    #[test]
    fn negation_excludes_subjects_with_the_clause() {
        let phone = json!({"description": "Google Pixel 9 Pro"});
        assert!(!matches("google -pro", phone.clone()));
        assert!(matches("google -max", phone.clone()));
        assert!(!matches(r#"-"pixel 9""#, phone.clone()));
        assert!(
            matches("google - pro", phone),
            "`- pro`: the lone hyphen is no negation"
        );
    }

    #[test]
    fn empty_and_wildcard_queries_match_anything_even_null() {
        for query in ["", "*", " * "] {
            assert!(matches(query, json!(null)), "{query:?}");
            assert!(matches(query, json!({"n": 1})), "{query:?}");
        }
        assert!(matches("-x", json!(null)));
        assert!(!matches("x", json!(null)));
    }

    #[test]
    fn objects_are_searched_except_system_attributes() {
        let doc = json!({"_id": "abc", "_type": "book", "body": [{"_key": "k1", "text": "hello"}]});
        assert!(matches("hello", doc.clone()));
        assert!(!matches("book", doc.clone()));
        assert!(!matches("abc", doc.clone()));
        assert!(matches("abc", json!([doc, "abc"])));
        assert!(!matches("1", json!({"n": 1})), "numbers are not text");
    }

    #[test]
    fn frequencies_count_each_required_clause_or_zero_when_excluded() {
        let text = json!("one fish two fish red fish");
        assert_eq!(counts("fish red", text.clone()), [3, 1]);
        assert_eq!(counts("fish blue", text.clone()), [3, 0]);
        assert_eq!(counts("fish -red", text.clone()), [0]);
        assert_eq!(counts(r#""two fish""#, text.clone()), [1]);
        assert_eq!(counts("*", text.clone()), [1]);
        assert_eq!(counts("-blue", text), [1]);
    }
}
