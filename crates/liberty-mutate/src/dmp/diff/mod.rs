//! Character diffs over UTF-16 text.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

mod affix;
mod bisect;
mod cleanup;
mod compute;
mod half_match;
mod model;
mod surrogate;

pub(crate) use cleanup::cleanup_semantic_lossless;
pub(crate) use compute::diff;
pub(crate) use model::{Diff, Op, destination_text, levenshtein, source_text, x_index};
