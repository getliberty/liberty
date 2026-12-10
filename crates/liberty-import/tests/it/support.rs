//! Shared harness of the pipeline tests (`import`, `resume`, `report`): a
//! migrated store with project `p1`, an upload service over an in-memory
//! blob store, and synthetic export directories written to a temp dir.

use std::fs;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use liberty_assets::{
    BlobConfig, ComputePool, ContentDigests, ContentHasher, ObjectStoreBlobs, PublicCdnUrl,
    StoreAssetCatalog, StoreAssetDocuments, UploadService,
};
use liberty_core::{AclMode, DatasetScope, Limits};
use liberty_import::{ArchiveReader, ImportOptions, ImportReport, Result, import_archive};
use liberty_store::{DatasetHandle, ImportMode, NewProject, Store, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};
use tempfile::TempDir;

/// The base every asset document URL starts with.
pub(crate) const CDN: &str = "https://cdn.example.test";

pub(crate) type Uploads = UploadService<ObjectStoreBlobs, StoreAssetCatalog, StoreAssetDocuments>;

/// A migrated store, project `p1` and its dataset `production`.
pub(crate) struct Env {
    pub(crate) store: Store,
    pub(crate) ds: DatasetHandle,
    pub(crate) uploads: Uploads,
    pub(crate) blobs: ObjectStoreBlobs,
    pub(crate) connect: PgConnectOptions,
}

pub(crate) async fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    let options = StoreOptions {
        statement_timeout: Duration::from_secs(30),
        ..StoreOptions::TEST
    };
    let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), options).unwrap();
    store.migrate().await.unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    store
}

pub(crate) async fn dataset(store: &Store, name: &str) -> DatasetHandle {
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: name.parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "test")
        .await
        .unwrap();
    store.dataset(&scope).await.unwrap()
}

async fn uploads(store: &Store, limits: &Limits) -> (Uploads, ObjectStoreBlobs) {
    let blobs = BlobConfig::from_url("memory://")
        .unwrap()
        .connect(limits.assets.blob)
        .await
        .unwrap();
    let pool = Arc::new(ComputePool::new(limits, NonZeroUsize::MIN).unwrap());
    let service = UploadService::new(
        blobs.clone(),
        StoreAssetCatalog::new(store.clone()),
        StoreAssetDocuments::new(store.clone()),
        pool,
        PublicCdnUrl::new(CDN).unwrap(),
        *limits,
    )
    .unwrap();
    (service, blobs)
}

pub(crate) async fn env(pool: PgPoolOptions, connect: PgConnectOptions) -> Env {
    env_with(pool, connect, &Limits::DEFAULT).await
}

/// An environment whose upload service has `limits`.
pub(crate) async fn env_with(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    limits: &Limits,
) -> Env {
    let store = store(pool, &connect).await;
    let ds = dataset(&store, "production").await;
    let (uploads, blobs) = uploads(&store, limits).await;
    Env {
        store,
        ds,
        uploads,
        blobs,
        connect,
    }
}

/// Default options (`create` mode, two uploads in flight, no CDN hosts
/// counted).
pub(crate) fn options() -> ImportOptions {
    ImportOptions::new(ImportMode::Create, NonZeroUsize::new(2).unwrap(), &[])
}

impl Env {
    /// Imports the export at `path` into `ds` with `options`.
    pub(crate) async fn import_into(
        &self,
        ds: &DatasetHandle,
        path: &Path,
        options: &ImportOptions,
    ) -> Result<ImportReport> {
        let limits = options.limits;
        let path = path.to_owned();
        import_archive(
            &self.store,
            Some(&self.uploads),
            ds,
            move || ArchiveReader::open(&path, limits),
            options,
        )
        .await
    }

    /// Imports the export at `path` into `production`.
    pub(crate) async fn import(
        &self,
        path: &Path,
        options: &ImportOptions,
    ) -> Result<ImportReport> {
        self.import_into(&self.ds, path, options).await
    }

    /// The stored body of `id` in `ds`, if any.
    pub(crate) async fn body_in(&self, ds: &DatasetHandle, id: &str) -> Option<serde_json::Value> {
        let mut conn = PgConnection::connect_with(&self.connect).await.unwrap();
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT body::text FROM public.documents WHERE dataset_id = $1 AND id = $2",
        )
        .bind(ds.id)
        .bind(id)
        .fetch_optional(&mut conn)
        .await
        .unwrap();
        row.map(|(text,)| serde_json::from_str(&text).unwrap())
    }

    /// The stored body of `id` in `production`, if any.
    pub(crate) async fn body(&self, id: &str) -> Option<serde_json::Value> {
        self.body_in(&self.ds, id).await
    }

    /// Every stored id of `ds` with its body minus `_rev`, in id order.
    pub(crate) async fn documents_in(&self, ds: &DatasetHandle) -> Vec<(String, String)> {
        let mut conn = PgConnection::connect_with(&self.connect).await.unwrap();
        sqlx::query_as(
            "SELECT id, (body::jsonb - '_rev')::text FROM public.documents
              WHERE dataset_id = $1 AND id NOT LIKE 'image-%' AND id NOT LIKE 'file-%'
              ORDER BY id",
        )
        .bind(ds.id)
        .fetch_all(&mut conn)
        .await
        .unwrap()
    }

    /// How many transactions of `ds` wrote `id`.
    pub(crate) async fn transactions_of(&self, id: &str) -> i64 {
        let mut conn = PgConnection::connect_with(&self.connect).await.unwrap();
        sqlx::query_scalar(
            "SELECT count(*) FROM public.txn_index WHERE dataset_id = $1 AND doc_ids @> ARRAY[$2]",
        )
        .bind(self.ds.id)
        .bind(id)
        .fetch_one(&mut conn)
        .await
        .unwrap()
    }
}

/// A one-pixel PNG and its SHA-1 (hex).
pub(crate) fn png() -> (Vec<u8>, String) {
    let bytes = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let sha1 = sha1_of(&bytes);
    (bytes, sha1)
}

/// The SHA-1 (hex) of `bytes`.
pub(crate) fn sha1_of(bytes: &[u8]) -> String {
    digests_of(bytes).sha1.to_string()
}

pub(crate) fn digests_of(bytes: &[u8]) -> ContentDigests {
    let mut hasher = ContentHasher::new(u64::MAX);
    hasher.update(bytes).unwrap();
    hasher.finish()
}

/// A synthetic `sanity dataset export` directory.
pub(crate) struct Export {
    dir: TempDir,
}

impl Export {
    /// An export whose `data.ndjson` holds `docs`, one per line.
    pub(crate) fn new(docs: &[String]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut ndjson = docs.join("\n");
        ndjson.push('\n');
        fs::write(dir.path().join("data.ndjson"), ndjson).unwrap();
        Self { dir }
    }

    /// Writes `assets.json`.
    pub(crate) fn assets_json(self, text: &str) -> Self {
        fs::write(self.dir.path().join("assets.json"), text).unwrap();
        self
    }

    /// Writes `images/<name>` or `files/<name>` (`folder`).
    pub(crate) fn asset(self, folder: &str, name: &str, bytes: &[u8]) -> Self {
        let sub = self.dir.path().join(folder);
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join(name), bytes).unwrap();
        self
    }

    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }
}
