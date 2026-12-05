//! The schema diff `sanity graphql deploy` validates against: a port of
//! graphql-js `findBreakingChanges`/`findDangerousChanges` (MIT: licence
//! and changes in the crate's `THIRD-PARTY-NOTICES`, revision in decision
//! `2026-12-05-graphql-schema-diff`), the
//! part a gen3 specification can reach: [`diff`] and the type-level
//! changes (`type_changes.rs`), fields and input fields (`fields.rs`),
//! arguments (`args.rs`), the rules for which type changes are safe
//! (`compat.rs`) and graphql-js's matching by name (`matched.rs`). Names
//! and descriptions (`change.rs`) are graphql-js's, word for word: the CLI
//! prints them and ignores `OPTIONAL_INPUT_FIELD_ADDED` by name.
//!
//! Cost: O(types + fields + arguments + members) with hashed name lookups.

mod args;
mod change;
mod compat;
mod fields;
mod matched;
mod type_changes;

pub use change::{BreakingChangeType, Change, DangerousChangeType, SchemaChanges};
pub use type_changes::diff;
