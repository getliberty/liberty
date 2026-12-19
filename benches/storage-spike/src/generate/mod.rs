//! Deterministic synthetic Sanity-shaped documents and the `COPY` loader.
//!
//! Layout: 95% published documents over 10 types (`article` 40%), 5% drafts. 80% of the drafts
//! overlay an existing published document (`drafts.<id>`), 20% are draft-only (never published).
//! Drafts are recent (last 7 days); published documents span two years.
//!
//! - `rng`: the deterministic random source and document ids;
//! - `layout`: which position holds which type and id;
//! - `document`: one generated document;
//! - `copy`: streaming every document into Postgres.

mod copy;
mod document;
mod layout;
mod rng;

pub use copy::{DATASET, PROJECT, load};
pub use document::{GenDoc, NOW, document, rev, ts};
pub use layout::{CATEGORIES, Layout};
pub use rng::{Rng, id_for};
