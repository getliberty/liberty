//! Failures of the catalog ports.

use liberty_core::Sha256Hex;
use liberty_store::{CommitError, StoreError};

use super::probe_json::ProbeError;

/// Why an [`super::AssetCatalog`] operation failed.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// An image blob is stored without its header facts: it cannot be
    /// planned without reading and probing its bytes.
    #[error("image blob {sha256} is stored without its header facts")]
    MissingProbe {
        /// The blob.
        sha256: Sha256Hex,
    },
    /// A blob's stored header facts could not be written or read back.
    #[error("the header facts of blob {sha256} cannot be stored or read: {source}")]
    Probe {
        /// The blob.
        sha256: Sha256Hex,
        /// What is wrong with them.
        #[source]
        source: ProbeError,
    },
}

/// Why finding or creating an asset document failed.
#[derive(Debug, thiserror::Error)]
pub enum DocumentsError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A stored document is not JSON the value model reads.
    #[error("a stored asset document cannot be read: {0}")]
    Stored(#[source] liberty_value::Error),
    /// The caller's write grants do not allow creating the document.
    #[error("the caller may not create this asset document")]
    Forbidden,
    /// The commit that creates the document failed.
    #[error("the asset document commit failed: {0}")]
    Commit(#[source] Box<CommitError>),
    /// The built document is no valid `createIfNotExists` (a bug of the
    /// document builders).
    #[error("the asset document cannot be committed: {0}")]
    Invalid(#[source] liberty_mutate::MutationDecodeError),
    /// The commit's receipt is not one `createIfNotExists` result with its
    /// document (a bug of the commit path).
    #[error("the asset document commit returned an unexpected receipt")]
    UnexpectedReceipt,
}
