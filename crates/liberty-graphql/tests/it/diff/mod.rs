//! Task `MG1b`: the schema diff names each change as graphql-js
//! `findBreakingChanges`/`findDangerousChanges` (16.x) does, type and
//! description word for word, because `sanity graphql deploy` prints and
//! filters them. `support.rs` holds the base specification and its edits;
//! `type_changes.rs` and `field_changes.rs` hold one test per change name.

mod field_changes;
mod support;
mod type_changes;
