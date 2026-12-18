//! The official GROQ test suite (`sanity-io/groq-test-suite`) in the `conformance` stage.
//!
//! - `compare`: JSON equality the way the suite defines it: numbers compare as `f64`.
//! - `dataset`: resolving a dataset to its documents: inline, or the file `fetch` cached.
//! - `entry`: the compiled suite file: one JSON object per line, a dataset or a test.
//! - `fetch`: completing a fetched checkout.
//! - `run`: running suite tests against the `liberty-groq` engine.
//! - `score_rank`: `_score` → `_pos`, as groq-js's own runner compares scored results.
//! - `source`: the `Suite` implementation of the GROQ test suite.
//! - `version`: the GROQ version a test declares, and which `GroqVersion` of the engine runs it.

mod compare;
mod dataset;
mod entry;
mod fetch;
mod run;
mod score_rank;
mod source;
mod version;

#[cfg(test)]
mod tests;

pub use source::GroqSuite;
