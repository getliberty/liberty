//! Tokens and pattern terms of the `match` operator.
//!
//! The spec leaves tokenization to the implementation; this follows groq-js
//! (`shared/matching.ts`), which runs JavaScript regular expressions over
//! UTF-16 text. To reproduce it exactly, tokens are UTF-16 code units:
//!
//! 1. Runs of `.` next to an ASCII word character (`[A-Za-z0-9_]`) are
//!    removed, so `ding.dong` is the single token `dingdong`.
//! 2. The text splits on whitespace (JavaScript `\s`) and on
//!    ``!@#$%^&*(),\/?";:{}|[]+<>-``. Patterns keep `*` inside a term.
//! 3. A pattern term (at most 1024 code units) matches a whole token,
//!    case-insensitively; `*` matches any run of code units and a remaining
//!    `.` matches any single code unit.
//!
//! Terms are folded once. Plain ASCII subjects lend tokens directly to
//! the matcher, which folds only the units it compares. Subjects requiring
//! dot removal or Unicode processing stream through one reusable buffer.
//!
//! Unverified: the `wildcardMatchSegmentation` suite feature (163 tests)
//! appears to need no second segmentation mode, since every case checked
//! offline passes with these rules. This stays a claim until the conformance
//! runner confirms it.

mod term;
mod tokens;

pub(crate) use term::{LongTerms, Term, analyze_pattern};
pub(crate) use tokens::{Token, for_each_token};
