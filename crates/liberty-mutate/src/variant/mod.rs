//! Content variant planner (see
//! `vendor/sanity/packages/sanity/src/core/variants/ACTIONS.md`).
//!
//! Pure planner: turns a [`VariantAction`] into plain [`crate::Mutation`]s
//! over a [`crate::TxnSource`] view. No I/O.
//!
//! # Modules
//!
//! - `model`: [`VariantAction`], [`VariantBundle`], [`VariantDocumentAction`],
//!   [`VariantDocumentCreate`].
//! - `scope`: deterministic opaque `scopeId` derivation (OQ-28) and variant id
//!   formatting.
//! - `conditions`: [`Conditions`] validation (keys `[a-z][a-z0-9_-]{0,63}`,
//!   no `_`/`$` prefix, non-empty values).
//! - `system`: server-managed `_system` fields, body rewriting, and patch-path
//!   mutability guards.
//! - `targets`: single-source-of-truth target id and scope resolution shared by
//!   planning and read-set derivation.
//! - `plan`: [`plan_variant`] entry point.
//! - `error`: [`VariantError`] and [`VariantPlanError`].

mod conditions;
mod error;
mod model;
mod plan;
mod scope;
mod system;
mod targets;

pub use conditions::Conditions;
pub use error::{VariantError, VariantPlanError};
pub use model::{VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate};
pub use plan::plan_variant;
