//! `fact-echo`: every registered fact has one home. The
//! registry `.config/facts.toml` names each fact's home and how to read its
//! values from there; any other tracked file holding a value is an error
//! (test code and comment lines of Rust files excepted). One key of a TOML
//! file may be exempt (`[[exempt-key]]`): a checked mirror that a tool cannot
//! read from the home; every other line of that file is still checked. Like
//! the baseline, the registry only tightens: a new `exempt` or `exempt-key`
//! entry or a removed fact versus the base revision is an error unless a
//! matching change record names it in the same diff.
//!
//! - `echo`: the `fact-echo` rule: no tracked file holds a registered fact's value outside its home
//! - `registry`: the fact registry `.config/facts.toml`.

mod echo;
mod registry;

pub(crate) use echo::FactEcho;
