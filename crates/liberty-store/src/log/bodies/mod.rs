//! Document bodies across the log: what one transaction did to each
//! document, and a document as any sequenced transaction left it (what
//! `log::change` materializes bodies from).
//!
//! - `effects`: what effects are diffed over (bodies without `_rev`):
//!   [`apply_effect`], `effects_of` and its wire shape `effects_value`.
//! - `document_after`: a document as a sequenced transaction left it
//!   (`document_after.sql`).

mod document_after;
pub(crate) mod effects;

pub(crate) use document_after::{document_after, documents_after};
pub use effects::{apply_effect, effects_of, effects_value};
