//! [`StoreAssetDocuments`]: the asset documents of a [`Store`], read
//! through its read path. `find` is `Store::fetch_in`; `locate` (the CDN's
//! lookup) is `AssetBlobs::in_dataset`, one statement for the document, the
//! blob and the dataset's modes. `create_if_missing` is the commit
//! adapter (`store_documents`).

use liberty_core::{AssetId, DatasetScope};
use liberty_store::{
    AssetPresence, DatasetHandle, FetchRequest, Fetched, ReadAccess, RequestedId, Store, StoreError,
};
use liberty_value::Value;

use super::store_catalog::blob_facts;
use super::{AssetDocuments, CatalogError, Created, DocumentsError, Uploader, store_documents};
use crate::document::AssetDocument;
use crate::error::AssetError;
use crate::serve::{AssetLocation, AssetLocator, StoredAsset};

/// The asset documents of a [`Store`].
#[derive(Debug, Clone)]
pub struct StoreAssetDocuments {
    store: Store,
}

impl StoreAssetDocuments {
    /// The asset documents in `store`.
    pub const fn new(store: Store) -> Self {
        Self { store }
    }
}

impl AssetDocuments for StoreAssetDocuments {
    async fn find(
        &self,
        ds: &DatasetHandle,
        id: &AssetId,
        access: ReadAccess,
    ) -> Result<Option<AssetDocument>, DocumentsError> {
        let request = FetchRequest {
            ids: vec![RequestedId::Document(id.document_id())],
            include_all_versions: false,
        };
        let fetched = self
            .store
            .fetch_in(&ds.scope, &request, |_| access)
            .await
            .map_err(DocumentsError::Store)?;
        for entry in fetched {
            if let Fetched::Found { body, .. } = entry {
                let value: Value = body.as_json().parse().map_err(DocumentsError::Stored)?;
                return Ok(Some(AssetDocument::from_value(value)));
            }
        }
        Ok(None)
    }

    async fn create_if_missing(
        &self,
        ds: &DatasetHandle,
        doc: AssetDocument,
        uploader: &Uploader,
    ) -> Result<Created, DocumentsError> {
        store_documents::create_if_missing(&self.store, ds, doc, uploader).await
    }
}

impl AssetLocator for StoreAssetDocuments {
    async fn locate(
        &self,
        scope: &DatasetScope,
        asset: &AssetId,
    ) -> Result<Option<AssetLocation>, AssetError> {
        let lookup = match self
            .store
            .catalog()
            .asset_blobs()
            .in_dataset(scope, asset)
            .await
        {
            Ok(lookup) => lookup,
            Err(StoreError::ProjectNotFound | StoreError::DatasetNotFound(_)) => return Ok(None),
            Err(error) => return Err(CatalogError::Store(error).into()),
        };
        let asset = match lookup.presence {
            AssetPresence::NoDocument => None,
            AssetPresence::NoBlob => {
                // Not found for the client, like a missing document; the
                // log tells a document written without its bytes apart.
                tracing::debug!(%asset, dataset = %scope.dataset, "asset document without stored bytes");
                None
            }
            AssetPresence::Stored { blob, document } => Some(StoredAsset {
                blob: blob_facts(&blob)?,
                original_filename: document.original_filename,
                mime_type: document.mime_type,
            }),
        };
        Ok(Some(AssetLocation {
            access: lookup.asset_access,
            asset,
        }))
    }
}
