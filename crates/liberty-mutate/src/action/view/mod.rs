//! The documents as an actions request sees them while it is expanded:
//! the snapshot the store reads, overlaid with what the request's earlier
//! actions wrote. Studio sends `create` and `edit` actions for one new
//! document in one request, so each action must see the ones before it.
//!
//! Each document is read at most once: `View::load` asks the source once
//! for the family listings deletes need, then reads every other id the
//! actions name (the store answers from what it fetched for the locked
//! families). Bodies are held as O(1) clones. An
//! edit's patch is not applied here (the transaction engine applies it):
//! it is queued on the document and applied only if a later action of the
//! same request reads that body, so an ordinary edit costs no patch work.
//!
//! - `source`: the read port and reading one document through it.
//! - `state`: what the request knows per document; the first read.
//! - `read`: existence, revisions and current bodies.
//! - `write`: writes, recording the mutations.

mod read;
mod source;
mod state;
mod write;

pub use source::ActionSource;
pub(crate) use source::Outcome;
pub(crate) use state::View;
