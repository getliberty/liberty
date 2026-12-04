//! Phrase matching over a token stream: shift-and (Baeza-Yates–Gonnet) on
//! a bitset of matched prefixes, so a phrase of `m` terms costs one pass
//! over the tokens and only tests the terms that could extend a prefix:
//! `O(tokens × live prefixes)`, `O(m / 64)` words of state, no buffering.

use crate::semantics::match_terms::{Term, Token};
use crate::semantics::meter::{Meter, Work};

/// Advances the prefix state `words` of the phrase `terms` by one
/// case-folded `token`: bit `i` is set afterwards when `terms[..=i]` match
/// the last `i + 1` tokens. Returns whether the whole phrase ends at this
/// token. A phrase without terms never ends. Each term comparison is paid
/// to `work`.
pub(super) fn advance<M: Meter>(
    terms: &[Term],
    words: &mut [u64],
    token: Token<'_>,
    work: &mut Work<M>,
) -> Result<bool, M::Stop> {
    // The empty prefix always matches, so term 0 is always a candidate.
    let mut carry = 1_u64;
    for (index, word) in words.iter_mut().enumerate() {
        let old = *word;
        let mut candidates = (old << 1) | carry;
        carry = old >> 63;
        let mut next = 0_u64;
        while candidates != 0 {
            let bit = candidates.trailing_zeros();
            candidates &= candidates - 1;
            let Some(term) = terms.get(index * 64 + bit as usize) else {
                break;
            };
            if term.matches(token, work)? {
                next |= 1 << bit;
            }
        }
        *word = next;
    }
    Ok(terms.len().checked_sub(1).is_some_and(|last| {
        words
            .get(last / 64)
            .is_some_and(|word| word >> (last % 64) & 1 == 1)
    }))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::ops::ControlFlow;

    use super::advance;
    use crate::semantics::match_terms::{LongTerms, Term, analyze_pattern, for_each_token};
    use crate::semantics::meter::{Free, Work};

    /// The token positions (0-based) at which `phrase` ends in `text`.
    fn ends(phrase: &str, text: &str) -> Vec<usize> {
        let mut terms: Vec<Term> = Vec::new();
        analyze_pattern(phrase, LongTerms::Truncate, &mut terms);
        let mut words = vec![0; terms.len().div_ceil(64)];
        let (mut at, mut out) = (0, Vec::new());
        let ControlFlow::Continue(()) = for_each_token(text, &mut Vec::new(), |token| {
            let Ok(ended) = advance(&terms, &mut words, token, &mut Work::new(Free));
            if ended {
                out.push(at);
            }
            at += 1;
            ControlFlow::<Infallible>::Continue(())
        });
        out
    }

    #[test]
    fn phrases_match_consecutive_tokens_in_order() {
        assert_eq!(ends("google pixel 9", "the Google Pixel 9 phone"), [3]);
        assert_eq!(ends("pixel google", "google pixel"), Vec::<usize>::new());
        assert_eq!(ends("google pixel", "google x pixel"), Vec::<usize>::new());
        assert_eq!(ends("a a", "a a a"), [1, 2]);
        assert_eq!(ends("a b", "a a b"), [2]);
    }

    #[test]
    fn the_last_word_may_be_a_prefix() {
        assert_eq!(ends("find o*", "Find out more"), [1]);
        assert_eq!(ends("find o*", "find nothing"), Vec::<usize>::new());
    }

    #[test]
    fn phrases_longer_than_one_word_of_state_carry_across_words() {
        let phrase = "w ".repeat(70);
        assert_eq!(ends(&phrase, &"w ".repeat(70)), [69]);
        assert_eq!(ends(&phrase, &"w ".repeat(71)), [69, 70]);
        assert_eq!(ends(&phrase, &"w ".repeat(69)), Vec::<usize>::new());
    }

    #[test]
    fn a_phrase_without_terms_never_ends() {
        assert_eq!(ends("", "anything at all"), Vec::<usize>::new());
    }
}
