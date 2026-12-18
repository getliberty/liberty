//! The probe table: one row per probe, grouped by API area. Request bodies are
//! the ones `@sanity/client`'s unit tests send (recorded in
//! `target/verify/artifacts/client-unit/requests-*.ndjson`), never invented
//! shapes; each probe then varies the axes that decide behaviour (the
//! document missing or existing, draft, published or version, a right or
//! wrong revision, the API version). A later task adds its probe here and
//! runs `cargo xtask oracle record --probe <name>`.
//!
//! - `table`: [`all`], every probe in recording order.
//! - `steps`: the request builders and setup steps the groups share.
//! - `documents`: probes that write documents (mutate, actions, versions,
//!   variants, releases).
//! - `history`: history documents, transactions, events and export.
//! - `management`: datasets, embeddings, projects, comments, auth, roles.
//! - `query`: query parameters, parse errors and the global live events stream.
//! - `assets`: an image upload and the image CDN's focal-point handling.
//! - `migration`: the migration corpus seeded, exported, imported and
//!   exported again by the pinned Sanity CLI (M6-O1).

mod assets;
mod documents;
mod history;
mod management;
mod migration;
mod query;
mod steps;
mod table;

pub(crate) use migration::CORPUS_DIR;
pub(crate) use table::all;
