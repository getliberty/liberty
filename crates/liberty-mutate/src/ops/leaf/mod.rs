//! The leaf operations: `inc`/`dec` and `diffMatchPatch`, which rewrite the
//! primitive values their targets reach, through one walk
//! ([`rewrite::rewrite_leaves`]); each operation supplies the rewrite and
//! what a target that reaches no leaf means.

pub(super) mod dmp;
pub(super) mod inc;
mod rewrite;
