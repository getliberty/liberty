//! Incoming references (`GET /v{v}/data/references/{dataset}/documents/{id}/to`):
//! scans authorized datasets for cross-dataset and (optionally) internal
//! references pointing at a target document, enforcing each dataset's
//! [`ReadAccess`](super::ReadAccess).

mod model;
mod paths;
mod read;

pub use model::{IncomingReference, IncomingReferencesRequest, IncomingReferencesResult};
