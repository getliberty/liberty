//! Document and version actions (WP §5.3) against an in-memory lake that
//! executes the expanded mutations.
//!
//! - `families`: every action kind writes only members of the families
//!   it locks (`action_families`).

mod batches;
mod documents;
mod edit_revision;
mod families;
pub(crate) mod lake;
mod stamps;
mod versions;
