//! The upload response: `{"document": <asset document>}`
//! (the client reads `body.document`).

use serde::Serialize;

/// The body of a successful upload, new or deduplicated.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UploadResponse {
    /// The asset document, as stored.
    pub document: serde_json::Value,
}
