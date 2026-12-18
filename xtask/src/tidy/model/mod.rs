//! The workspace model every tidy rule reads: one walk of the
//! tree, each file read once, each `.rs` file lexed and parsed once into a
//! [`RustFile`] (flat tokens, comments, literal values, `syn` AST with spans,
//! test lines). Data files ([`Files`]: the fact registry and homes, configs,
//! the root listing), the conformance data ([`Lists`], [`Lock`]) and git
//! history ([`History`]: files at the base, revert queries) are read through
//! the model on first use and shared. Rules never walk the tree, read a file
//! or run `git` themselves.
//!
//! - `data`: what the model reads besides the sources.
//! - `filter`: which files the model reads: all of them, or (`--file`, `--changed`) the named files
//!   and everything below the named directories.
//! - `lines`: byte offset to line number, by binary search over the line starts (`O(log lines)` per
//!   lookup, built once per file in `O(bytes)`).
//! - `rust`: one `.rs` file, lexed and parsed once.
//! - `sources`: `Model`: the workspace as tidy's rules see it.
//! - `test_items`: test code by attribute.
//! - `tokens`: the flat token view of one lexed `.rs` file: every token in source order (groups as
//!   `Open`/`Close` markers), every literal's value, and every comment.
//! - `walk`: the one walk of the workspace tree.

mod data;
mod filter;
mod lines;
mod rust;
mod sources;
mod test_items;
mod tokens;
mod walk;

pub(crate) use data::{
    CLONE_SCAN, Checkout, Duplicate, Files, History, Likeness, Lock, Span, list_path, lists_at,
};
pub(crate) use filter::Filter;
pub(crate) use rust::{CodeRoot, RustFile};
pub(crate) use sources::{Model, TextFile, Tracked};
pub(crate) use test_items::has_cfg_test;
pub(crate) use tokens::{Delim, LitKind, TokKind};
