//! The `match` operator (spec §Match operator).

mod pattern;
mod rules;

pub use pattern::MatchPattern;
pub(crate) use rules::{MatchRules, text_match};
