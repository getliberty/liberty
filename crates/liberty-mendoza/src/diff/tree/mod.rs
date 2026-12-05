//! The two documents as the differ sees them: flattened, hashed and
//! indexed, with the subtrees they share left unhashed.

mod digest;
mod index;
mod list;
mod same_storage;

pub(crate) use digest::Digest;
pub(crate) use index::HashIndex;
pub(crate) use list::HashList;
pub(crate) use same_storage::Shared;
