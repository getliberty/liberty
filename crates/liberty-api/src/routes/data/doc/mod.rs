//! Authorized document reads by ID. The HTTP adapter (`handler`) handles
//! versioned options and decodes the path with `extract::document_ids`.
//! The store resolves the dataset, ACL mode and documents in one statement.
//! Stored JSON passes through without parsing. The encoded response holds
//! its share of result memory until dropped (`sec/doc-response-unbudgeted`).
//! - `read`: authorize, fetch and encode documents within the result budget.

mod handler;
pub(super) mod read;

pub(super) use handler::ENDPOINT;
