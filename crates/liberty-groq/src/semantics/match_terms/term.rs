//! Pattern terms: a pattern string analysed into terms, and a term matched
//! against one case-folded token.

use std::convert::Infallible;
use std::ops::ControlFlow;

use liberty_core::GroqGrammar;

use super::tokens::{DOT, Token, scan};
use crate::semantics::meter::{Meter, Work};

/// One whitespace- or punctuation-separated term of a pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Term(Box<[Atom]>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Atom {
    /// `*`: any run of code units.
    AnyRun,
    /// `.`: any one code unit.
    AnyUnit,
    /// A case-folded code unit.
    Unit(u16),
}

const STAR: u16 = 0x2A;

/// What becomes of a pattern term longer than `GroqGrammar::MAX_MATCH_TERM_LENGTH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LongTerms {
    /// Cut to the limit (GROQ 1.x, as groq-js does).
    Truncate,
    /// Dropped from the pattern (legacy GROQ `0.1`: a term of 100,000
    /// digits does not stop `"i* <digits>"` from matching `"id"`).
    Drop,
}

/// Appends the terms of a pattern string to `terms`.
pub(crate) fn analyze_pattern(text: &str, long: LongTerms, terms: &mut Vec<Term>) {
    let mut buffer = Vec::new();
    let ControlFlow::Continue(()) = scan(text, true, &mut buffer, |units| {
        let units = match units.get(..GroqGrammar::MAX_MATCH_TERM_LENGTH) {
            Some(cut) if cut.len() < units.len() && long == LongTerms::Drop => {
                return ControlFlow::Continue(());
            }
            Some(cut) => cut,
            None => units,
        };
        terms.push(Term(
            units
                .iter()
                .map(|&unit| match unit {
                    STAR => Atom::AnyRun,
                    DOT => Atom::AnyUnit,
                    _ => Atom::Unit(unit),
                })
                .collect(),
        ));
        ControlFlow::<Infallible>::Continue(())
    });
}

impl Term {
    /// Whether the term is only `*`s: it matches every token.
    pub(crate) fn is_wildcard(&self) -> bool {
        self.0.iter().all(|atom| *atom == Atom::AnyRun)
    }

    /// Whether the term holds a `*` anywhere.
    pub(crate) fn has_wildcard(&self) -> bool {
        self.0.contains(&Atom::AnyRun)
    }

    /// Whether this term matches the whole of a case-folded `token`.
    ///
    /// Greedy wildcard matching that backtracks to the most recent `*`:
    /// linear in practice, `O(term × token)` at worst. Every comparison is
    /// a unit of `work`, paid while it runs, so a refusing meter stops even
    /// the worst case within a chunk.
    pub(crate) fn matches<M: Meter>(
        &self,
        token: Token<'_>,
        work: &mut Work<M>,
    ) -> Result<bool, M::Stop> {
        let atoms = &self.0;
        let (mut a, mut t) = (0, 0);
        let mut backtrack: Option<(usize, usize)> = None;
        // Comparisons not yet added to `work`: a register, not a call, in
        // the loop.
        let mut spent = 0_u64;
        while let Some(unit) = token.unit(t) {
            spent += 1;
            match atoms.get(a) {
                Some(Atom::AnyRun) => {
                    backtrack = Some((a, t));
                    a += 1;
                }
                Some(Atom::AnyUnit) => (a, t) = (a + 1, t + 1),
                Some(Atom::Unit(expected)) if *expected == unit => (a, t) = (a + 1, t + 1),
                _ => {
                    let Some((star, start)) = backtrack else {
                        work.add(spent)?;
                        return Ok(false);
                    };
                    // Only retries make the loop super-linear.
                    if Work::<M>::due(spent) {
                        work.add(std::mem::take(&mut spent))?;
                    }
                    backtrack = Some((star, start + 1));
                    (a, t) = (star + 1, start + 1);
                }
            }
        }
        work.add(spent)?;
        Ok(atoms
            .get(a..)
            .is_some_and(|rest| rest.iter().all(|atom| *atom == Atom::AnyRun)))
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use super::{LongTerms, Term, analyze_pattern};
    use crate::semantics::match_terms::for_each_token;
    use crate::semantics::meter::{Free, Work};

    fn terms(pattern: &str) -> Vec<Term> {
        let mut out = Vec::new();
        analyze_pattern(pattern, LongTerms::Truncate, &mut out);
        out
    }

    fn term_matches(pattern: &str, token: &str) -> bool {
        let terms = terms(pattern);
        let [term] = terms.as_slice() else {
            return false;
        };
        let first = for_each_token(token, &mut Vec::new(), |t| {
            let Ok(matched) = term.matches(t, &mut Work::new(Free));
            ControlFlow::Break(matched)
        });
        matches!(first, ControlFlow::Break(true))
    }

    #[test]
    fn patterns_keep_stars_inside_terms() {
        assert_eq!(terms("hel* bar").len(), 2);
        assert_eq!(terms("").len(), 0);
        assert_eq!(terms("-- !").len(), 0);
        assert_eq!(terms("*").len(), 1);
        // `ding.*` loses its dot: `.` precedes `*` after a word character.
        assert_eq!(terms("ding.*"), terms("ding*"));
        assert_eq!(terms("*.dong"), terms("*dong"));
    }

    #[test]
    fn terms_match_whole_tokens_case_insensitively() {
        assert!(term_matches("hello", "HELLO"));
        assert!(term_matches("HeLLo", "hello"));
        assert!(term_matches("посчастливится", "ПОСЧАСТЛИВИТСЯ"));
        assert!(!term_matches("hell", "hello"));
        assert!(!term_matches("hello", "hell"));
        assert!(!term_matches("foos", "foo"));
    }

    #[test]
    fn stars_match_any_run() {
        for (pattern, token) in [
            ("hello*", "hello"),
            ("hel*", "hello"),
            ("*ld", "world"),
            ("h*l*o", "hello"),
            ("*", "anything"),
            ("**", "x"),
            ("ding.*ong", "dingdong"),
            ("a*b*c", "aXbYbZc"),
        ] {
            assert!(term_matches(pattern, token), "{pattern} ~ {token}");
        }
        assert!(!term_matches("a*b", "ab_c"));
        assert!(!term_matches("*x", "abc"));
    }

    #[test]
    fn surviving_dots_match_one_code_unit() {
        assert!(term_matches("ü.ü", "üxü"));
        assert!(!term_matches("ü.ü", "üü"));
        assert!(!term_matches("ü.ü", "ü😀ü"));
        assert!(term_matches("ü..ü", "ü😀ü"));
    }

    #[test]
    fn legacy_drops_long_terms() {
        let mut out = Vec::new();
        analyze_pattern(
            &format!("i* {}", "1".repeat(1_100)),
            LongTerms::Drop,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        out.clear();
        analyze_pattern(&"1".repeat(1_024), LongTerms::Drop, &mut out);
        assert_eq!(out.len(), 1, "a term at the limit is kept");
    }

    #[test]
    fn long_terms_are_truncated() {
        let long = "a".repeat(1_100);
        assert!(term_matches(&long, &"a".repeat(1_024)));
        assert!(!term_matches(&long, &long));
    }
}
