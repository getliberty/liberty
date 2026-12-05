//! Pure, I/O-free Comments v2 domain model, Portable Text inline anchor
//! resolver (UTF-16 offsets + reference-weakened snapshots), and atomic
//! transaction mutation planner.
//!
//! Produces standard Sanity mutation [`liberty_value::Array`]s executed by
//! `liberty-store`'s `Store::commit_collaboration` in one atomic transaction.

mod anchor;
mod create;
mod error;
mod model;
mod plan;
mod reaction;

#[cfg(test)]
mod tests;

pub use anchor::resolve_portable_text_anchor;
pub use create::{CommentCreateInput, CommentTargetCreateInput, plan_create};
pub use error::CommentError;
pub use model::{
    AnchorPoint, AnchorUpdate, COMMENT_TYPE, CommentId, CommentStatus, PortableTextAnchor,
    ResolvedAnchor, SELECTION_END_MARKER, SELECTION_START_MARKER, StoredComment,
    target_document_ref,
};
pub use plan::{
    CommentUpdateInput, plan_add_reaction, plan_delete, plan_remove_reaction, plan_update,
};
pub use reaction::ReactionShortName;
