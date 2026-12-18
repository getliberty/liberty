//! The migration round trip (M6-O1): the corpus of
//! `conformance/cli-smoke/fixtures/migration/` seeded once into a scratch
//! dataset, then exported (raw and not), imported and exported again by the
//! pinned Sanity CLI, the three archives kept as fixtures.
//!
//! - `corpus`: the corpus files read and typed (documents, asset manifest, pointers).
//! - `seed`: the corpus as setup steps (uploads, actions, mutations).
//! - `round_trip`: the probe and the `MIG-<n>` questions it answers.
//! - `shapes`: one test per document shape the brief lists.
//! - `asset_shapes`: one test per asset shape the brief lists.
//!
//! The `tests` module checks the corpus well formed, its generated assets
//! current and the probes naming their questions.

mod corpus;
mod round_trip;
mod seed;

#[cfg(test)]
mod asset_shapes;
#[cfg(test)]
mod shapes;
#[cfg(test)]
mod tests;

pub(crate) use corpus::DIR as CORPUS_DIR;
pub(super) use round_trip::probes;
