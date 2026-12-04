//! Parsing a `text::query()` string into clauses.
//!
//! Syntax and behaviour follow Sanity's GROQ function reference,
//! "`text::query()`" (read 2026-12-04; groq-js and the GROQ spec do not define
//! the function): whitespace separates clauses, a `"…"` phrase keeps its
//! spaces, `-` directly before a clause negates it, `*` is a wildcard inside
//! a word. Each clause is analysed with the `match` tokenizer
//! (`match_terms`), so case folding, punctuation and wildcard rules are the
//! ones `match` uses; word-breaking characters inside a phrase are dropped
//! (`"Google-Pixel (9)"` is the phrase `google pixel 9`).

use crate::semantics::match_terms::{LongTerms, Term, analyze_pattern};

/// A compiled `text::query(…)`: what `subject match text::query(…)` tests.
/// Built once per distinct query string; matching is `search`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextQuery {
    /// The required clauses, then the excluded ones.
    pub(super) clauses: Box<[Clause]>,
    /// How many of `clauses` are required (they come first).
    pub(super) required: usize,
    /// The `u64` words of phrase state all clauses need together.
    pub(super) words: usize,
}

/// One word or phrase of a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Clause {
    /// Terms that must match consecutive tokens of one string (never empty).
    Phrase(Box<[Term]>),
    /// Never occurs: a phrase with a wildcard before its last word, which
    /// the reference answers with no results.
    Never,
}

impl Clause {
    /// The `u64` words of its phrase state: one bit per term.
    pub(super) fn words(&self) -> usize {
        match self {
            Self::Phrase(terms) => terms.len().div_ceil(64),
            Self::Never => 0,
        }
    }
}

/// What one raw clause means.
enum Analysed {
    /// Constrains nothing: no terms, or a lone `*`.
    Unconstrained,
    Clause(Clause),
}

impl TextQuery {
    /// Parses `text`. `O(text)`.
    pub(crate) fn parse(text: &str) -> Self {
        let mut required = Vec::new();
        let mut excluded = Vec::new();
        for raw in raw_clauses(text) {
            let (negated, body) = match raw.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, raw),
            };
            match (analyse(body), negated) {
                (Analysed::Clause(clause), false) => required.push(clause),
                // A negated clause that never occurs excludes nothing.
                (Analysed::Clause(Clause::Never) | Analysed::Unconstrained, true)
                | (Analysed::Unconstrained, false) => {}
                (Analysed::Clause(clause @ Clause::Phrase(_)), true) => excluded.push(clause),
            }
        }
        let count = required.len();
        let clauses: Box<[Clause]> = required.into_iter().chain(excluded).collect();
        let words = clauses.iter().map(Clause::words).sum();
        Self {
            clauses,
            required: count,
            words,
        }
    }

    /// Whether the query has no clauses: it matches every subject, null
    /// included (the reference: `""` and `*` match all documents).
    pub(crate) fn matches_everything(&self) -> bool {
        self.clauses.is_empty()
    }
}

/// What the clause `body` means.
fn analyse(body: &str) -> Analysed {
    let mut terms = Vec::new();
    // `"` separates tokens, so a phrase's quotes need no stripping.
    analyze_pattern(body, LongTerms::Truncate, &mut terms);
    match terms.as_slice() {
        [] => Analysed::Unconstrained,
        [only] if only.is_wildcard() => Analysed::Unconstrained,
        [init @ .., _] if init.iter().any(Term::has_wildcard) => Analysed::Clause(Clause::Never),
        _ => Analysed::Clause(Clause::Phrase(terms.into())),
    }
}

/// The whitespace-separated pieces of `text`; whitespace inside `"…"`
/// does not separate (Studio's own tokenizer, `search/common/token.ts`:
/// `(?:[^\s"]+|"[^"]*")+`). An unclosed quote runs to the end.
fn raw_clauses(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches(is_space);
        if rest.is_empty() {
            return None;
        }
        let mut quoted = false;
        let end = rest
            .char_indices()
            .find(|&(_, c)| {
                if c == '"' {
                    quoted = !quoted;
                }
                !quoted && is_space(c)
            })
            .map_or(rest.len(), |(at, _)| at);
        let (piece, tail) = rest.split_at(end);
        rest = tail;
        Some(piece)
    })
}

/// JavaScript's `\s`.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

#[cfg(test)]
mod tests {
    use super::{Clause, TextQuery, raw_clauses};

    /// Each clause's term count (`None`: never occurs), and how many are
    /// required.
    fn shape(text: &str) -> (Vec<Option<usize>>, usize) {
        let query = TextQuery::parse(text);
        let lengths = query
            .clauses
            .iter()
            .map(|clause| match clause {
                Clause::Phrase(terms) => Some(terms.len()),
                Clause::Never => None,
            })
            .collect();
        (lengths, query.required)
    }

    #[test]
    fn pieces_split_on_whitespace_outside_quotes() {
        let pieces: Vec<&str> = raw_clauses(r#" a  "b c" -"d e"f g"#).collect();
        assert_eq!(pieces, ["a", r#""b c""#, r#"-"d e"f"#, "g"]);
        assert_eq!(raw_clauses("  ").count(), 0);
        assert_eq!(raw_clauses(r#""open phrase"#).count(), 1);
    }

    #[test]
    fn words_phrases_and_negations_become_clauses() {
        assert_eq!(shape("dracula"), (vec![Some(1)], 1));
        assert_eq!(shape(r#""Google Pixel 9""#), (vec![Some(3)], 1));
        assert_eq!(shape("google -pro"), (vec![Some(1), Some(1)], 1));
        assert_eq!(shape(r#"-"exact phrase" x"#), (vec![Some(1), Some(2)], 1));
        assert_eq!(shape(r#""google -pro""#), (vec![Some(2)], 1));
    }

    #[test]
    fn empty_and_bare_wildcards_constrain_nothing() {
        for text in ["", "   ", "*", "**", "* *", "-", "- *"] {
            assert!(TextQuery::parse(text).matches_everything(), "{text:?}");
        }
        assert!(!TextQuery::parse("go*").matches_everything());
    }

    #[test]
    fn a_wildcard_before_the_last_phrase_word_never_matches() {
        assert_eq!(shape(r#""fi* o""#), (vec![None], 1));
        assert_eq!(shape(r#""find o*""#), (vec![Some(2)], 1));
        // Excluding a phrase that never matches excludes nothing.
        assert!(TextQuery::parse(r#"-"fi* o""#).matches_everything());
    }

    #[test]
    fn phrase_state_words_are_laid_out_per_clause() {
        let long = format!("\"{}\" x", "w ".repeat(65));
        let query = TextQuery::parse(&long);
        let words: Vec<usize> = query.clauses.iter().map(super::Clause::words).collect();
        assert_eq!((words, query.words), (vec![2, 1], 3));
    }
}
