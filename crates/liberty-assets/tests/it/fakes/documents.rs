//! [`FakeDocuments`]: the asset documents of the fake catalog, whose
//! names keep its blobs alive as the store's asset documents do.

use liberty_assets::{AssetDocument, AssetDocuments, Created, DocumentsError, Uploader};
use liberty_core::AssetId;
use liberty_store::{DatasetHandle, ReadAccess};

use super::FakeCatalog;

/// The asset documents of every dataset, in memory; creating one names its
/// blob for the liveness check of the catalog it came from.
#[derive(Clone)]
pub(crate) struct FakeDocuments {
    catalog: FakeCatalog,
}

impl FakeCatalog {
    /// The documents whose names keep this catalog's blobs alive.
    pub(crate) fn documents(&self) -> FakeDocuments {
        FakeDocuments {
            catalog: self.clone(),
        }
    }
}

impl AssetDocuments for FakeDocuments {
    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn find(
        &self,
        ds: &DatasetHandle,
        id: &AssetId,
        access: ReadAccess,
    ) -> Result<Option<AssetDocument>, DocumentsError> {
        let id = id.to_string();
        if !access.allows(&id) {
            return Ok(None);
        }
        let state = self.catalog.state();
        Ok(state
            .asset_documents
            .get(&ds.scope)
            .and_then(|dataset| dataset.get(&id))
            .cloned())
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn create_if_missing(
        &self,
        ds: &DatasetHandle,
        doc: AssetDocument,
        _uploader: &Uploader,
    ) -> Result<Created, DocumentsError> {
        let id = doc.as_value().get("_id").and_then(|id| id.as_str());
        let id = id.expect("the builders write an `_id`").to_owned();
        let mut state = self.catalog.state();
        let sha1 = id.split('-').nth(1).expect("an asset id has a hash part");
        state
            .named
            .insert((ds.scope.project.clone(), sha1.to_owned()));
        let dataset = state.asset_documents.entry(ds.scope.clone()).or_default();
        if let Some(existing) = dataset.get(&id) {
            return Ok(Created::Existing(existing.clone()));
        }
        dataset.insert(id, doc.clone());
        Ok(Created::New(doc))
    }
}
