//! The one way a refused document is reported.

use super::StoreError;

impl StoreError {
    /// The document `id` (or what stood in its place) cannot be stored, or
    /// is stored and not what it must be.
    pub(crate) fn invalid_document(id: &str, reason: impl Into<String>) -> Self {
        Self::InvalidDocument {
            id: id.to_owned(),
            reason: reason.into(),
        }
    }
}
