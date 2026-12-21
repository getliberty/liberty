//! What the database is made of: its tables and its optional indexes.
//!
//! - `migrate`: `liberty migrate`: applies pending schema migrations.
//! - `index`: `liberty index create|list|drop`: optional document indexes.

pub(crate) mod index;
pub(crate) mod migrate;
