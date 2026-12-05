//! Pure variant action planning: definition CRUD and document variant lifecycle.
//!
//! # Modules
//!
//! - `dispatch`: [`plan_variant`] entry point and shared source-read guards.
//! - `definition`: `variant.definition.{create,edit,delete}` planning.
//! - `document`: `document.variant.{create,edit,publish,unpublish,delete}` planning.

mod definition;
mod dispatch;
mod document;

pub use dispatch::plan_variant;
