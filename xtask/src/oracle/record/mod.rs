//! Recording: for each probe, a fresh scratch dataset (when it asks for
//! one), its steps in order at the recorder's pace, its teardown steps whatever
//! happened, the dataset deleted, then the fixture written, checked for
//! leaks first.
//!
//! - `run`: the loop over the probes, scratch datasets and teardown.
//! - `gate`: the main steps in order; a failed gate step skips the steps that need it.
//! - `http`: one HTTP step, sent, its binding learnt, normalized.
//! - `cli`: one CLI step, the pinned `sanity` run bounded in the probe's run directory.
//! - `archive`: the archive a CLI step keeps, extracted, scrubbed and leak-checked.

mod archive;
mod cli;
mod gate;
mod http;
mod run;

pub(crate) use run::record;

#[cfg(test)]
mod tests;
