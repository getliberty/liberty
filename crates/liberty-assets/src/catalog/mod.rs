//! The catalog ports ([`AssetCatalog`]: blob rows, claims, GC;
//! [`AssetDocuments`]: asset documents) and their adapters over
//! `liberty-store`.

mod error;
mod port;
mod probe_json;
mod store_catalog;
mod store_documents;
mod store_lookup;

pub use error::{CatalogError, DocumentsError};
pub use liberty_store::{BlobClaim, BlobGcVerdict, GcClaim, GcObjectsError, GcScan};
pub use port::{AssetCatalog, AssetDocuments, BlobFacts, Created, Uploader};
pub use probe_json::ProbeError;
pub use store_catalog::StoreAssetCatalog;
pub use store_lookup::StoreAssetDocuments;
