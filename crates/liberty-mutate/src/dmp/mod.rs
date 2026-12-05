//! The patch half of diff-match-patch, ported from
//! `@sanity/diff-match-patch` (Sanity's fork): patch text parsing with
//! UTF-8 offsets, and fuzzy application over UTF-16 text.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

mod apply;
mod bitap;
mod diff;
mod padding;
mod patch;
mod split_max;
mod text;
mod uri;
mod utf8;

pub(crate) use apply::apply_patches;
pub(crate) use patch::{DmpPatch, parse};
