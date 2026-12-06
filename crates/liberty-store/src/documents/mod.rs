//! Stored documents: the body type, its shadow (`documents.idx`), read
//! visibility (`sides`: the sides of a change a caller may see) and fetch
//! by id.

mod access;
mod authorship;
mod body;
mod export;
pub(crate) mod fetch;
mod grant_filter;
mod read_grant;
mod references;
mod requested_id;
pub(crate) mod shadow;
mod sides;

pub use access::ReadAccess;
pub use body::DocumentBody;
pub use export::{ExportDocument, ExportPage, ExportPages, ExportRequest};
pub use fetch::{FetchRequest, Fetched, OmitReason};
pub use read_grant::ReadGrant;
pub use references::{IncomingReference, IncomingReferencesRequest, IncomingReferencesResult};
pub use requested_id::RequestedId;
pub use sides::{GrantBoundary, VisibleSides};
