//! The CDN tests' fixture: a server over a real database and an in-memory
//! blob store; [`Cdn`] seeds assets through the upload service, as an
//! administrator's upload does, and writes forged documents as an editor
//! could.

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::sync::Arc;

use axum::body::Bytes;
use futures_util::StreamExt as _;
use image::{ImageFormat, RgbaImage};
use liberty_api::{AppStateBuilder, AssetServing, AssetUploads, HostConfig};
use liberty_assets::{
    BlobConfig, BodyStream, ComputePool, Created, PublicCdnUrl, ServeService, StoreAssetCatalog,
    StoreAssetDocuments, UploadKind, UploadRequest, UploadService, Uploader,
};
use liberty_auth::Authenticator;
use liberty_core::{AclMode, ApiVersion, AssetId, DatasetScope, HttpLimits, Limits};
use liberty_image::compat::CompatPolicy;
use liberty_store::{Author, DocumentBody, Store, WriteGrants};
use liberty_testkit::{TEST_LIMITS, TestResponse, TestServer};
use liberty_wire::UploadParams;
use liberty_wire::hosts::{LOCAL_API_SUFFIX, SANITY_API_SUFFIXES, sanity_cdn_host};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN_TOKEN, HOST, TestTokens, server_with, store};

/// How a test's CDN differs from the default.
pub(crate) struct Setup {
    pub limits: Limits,
    /// The server's bounds (default: the testkit's [`TEST_LIMITS`]).
    pub http: HttpLimits,
    pub compat: CompatPolicy,
    /// The compute pool uploads and renders run on (default: a new one).
    pub pool: Option<Arc<ComputePool>>,
    /// Who the tokens are (default: the administrator token, any project).
    pub auth: Arc<dyn Authenticator>,
    /// Any other change to the server's state (default: none).
    pub state: Box<dyn FnOnce(AppStateBuilder) -> AppStateBuilder + Send>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            limits: Limits::DEFAULT,
            http: TEST_LIMITS,
            compat: CompatPolicy::default(),
            pool: None,
            auth: Arc::new(TestTokens(&[ADMIN_TOKEN])),
            state: Box::new(|state| state),
        }
    }
}

/// A server with the asset CDN over `p1.d1`, and what seeds it.
pub(crate) struct Cdn {
    pub server: TestServer,
    pub store: Store,
    pub assets: Arc<AssetServing>,
    uploads: Arc<AssetUploads>,
}

/// One seeded asset: its CDN file name (`<sha1>[-WxH].<ext>`), its
/// document id and its bytes.
pub(crate) struct Seeded {
    pub file: String,
    pub id: String,
    pub bytes: Vec<u8>,
}

impl Cdn {
    /// A CDN set up by `setup`, on the default hosts plus a Sanity API
    /// suffix, which brings its CDN host ([`sanity_hosts`]).
    pub(crate) async fn with(store: Store, setup: Setup) -> Self {
        let Setup {
            limits,
            http,
            compat,
            pool,
            auth,
            state: configure,
        } = setup;
        let config = BlobConfig::from_url("memory://").unwrap();
        let blobs = config.connect(limits.assets.blob).await.unwrap();
        let cores = NonZeroUsize::new(2).unwrap();
        let pool = pool.unwrap_or_else(|| Arc::new(ComputePool::new(&limits, cores).unwrap()));
        let documents = StoreAssetDocuments::new(store.clone());
        let uploads = Arc::new(
            UploadService::new(
                blobs.clone(),
                StoreAssetCatalog::new(store.clone()),
                documents.clone(),
                Arc::clone(&pool),
                PublicCdnUrl::new(&format!("https://{}", sanity_hosts().cdn)).unwrap(),
                limits,
            )
            .unwrap(),
        );
        let service = ServeService::new(Arc::new(blobs), documents, pool, &limits, cores);
        let assets = Arc::new(service.with_compat(compat));
        let (served, uploaded) = (Arc::clone(&assets), Arc::clone(&uploads));
        let hosts = HostConfig::new([LOCAL_API_SUFFIX, sanity_hosts().api]).unwrap();
        let server = server_with(store.clone(), move |state| {
            configure(state)
                .hosts(hosts)
                .assets(served)
                .uploads(uploaded)
                .auth(auth)
                .limits(http)
        })
        .await;
        Self {
            server,
            store,
            assets,
            uploads,
        }
    }

    /// The default CDN over a fresh database with `p1.d1`.
    pub(crate) async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        Self::with(store(pool, connect, &[]).await, Setup::default()).await
    }

    /// Uploads `bytes` into `at` as `kind`, declared as `declared` and
    /// named `filename`.
    pub(crate) async fn upload(
        &self,
        at: &DatasetScope,
        kind: UploadKind,
        declared: Option<&str>,
        filename: Option<&str>,
        bytes: Vec<u8>,
    ) -> Seeded {
        let ds = self.store.dataset(at).await.unwrap();
        let request = UploadRequest {
            kind,
            declared_type: declared.map(|text| text.parse().unwrap()),
            params: UploadParams {
                filename: filename.map(str::to_owned),
                ..UploadParams::default()
            },
            provenance: None,
        };
        let chunk = Ok(Bytes::from(bytes.clone()));
        let body: BodyStream = futures_util::stream::iter([chunk]).boxed();
        let who = Uploader {
            author: Author::new("admin"),
            write_grants: WriteGrants::allow_all(),
            api_version: ApiVersion::V1,
        };
        let outcome = self.uploads.upload(&ds, request, body, &who).await.unwrap();
        let (Created::New(doc) | Created::Existing(doc)) = outcome.document;
        let json = doc.as_value().to_json_string();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        let id = json["_id"].as_str().unwrap().to_owned();
        let asset: AssetId = id.parse().unwrap();
        Seeded {
            file: asset.file_name(),
            id,
            bytes,
        }
    }

    /// Writes document `body` (JSON) into the dataset `at`, with no blob
    /// behind it.
    pub(crate) async fn document(&self, at: &DatasetScope, body: String) {
        let handle = self.store.dataset(at).await.unwrap();
        let doc = DocumentBody::from_json(body).unwrap();
        let docs: Vec<Result<_, std::convert::Infallible>> = vec![Ok(doc)];
        self.store.import(&handle, docs, "seed").await.unwrap();
    }

    /// An image upload of `bytes` (PNG, SVG, …) into `p1.<dataset>`.
    pub(crate) async fn image(&self, dataset: &str, bytes: Vec<u8>) -> Seeded {
        let at = scope(dataset);
        self.upload(&at, UploadKind::Image, None, None, bytes).await
    }

    /// A file upload of `bytes` (`notes.txt`, `text/plain`) into
    /// `p1.<dataset>`.
    pub(crate) async fn file(&self, dataset: &str, bytes: Vec<u8>) -> Seeded {
        self.file_as(dataset, bytes, "txt", "text/plain").await
    }

    /// A file upload of `bytes` into `p1.<dataset>`, named `notes.<ext>`
    /// and declared as `mime`.
    pub(crate) async fn file_as(
        &self,
        dataset: &str,
        bytes: Vec<u8>,
        ext: &str,
        mime: &str,
    ) -> Seeded {
        let name = format!("notes.{ext}");
        let (at, kind) = (scope(dataset), UploadKind::File);
        self.upload(&at, kind, Some(mime), Some(&name), bytes).await
    }

    /// `GET path` on `p1`'s host with `headers`.
    pub(crate) async fn get(&self, path: &str, headers: &[(&str, &str)]) -> TestResponse {
        self.server.request("GET", HOST, path, headers).await
    }
}

/// The Sanity API suffix the CDN fixture answers for, and its CDN host.
pub(crate) struct SanityHosts {
    pub api: &'static str,
    pub cdn: &'static str,
}

/// The first of Sanity's API suffixes and its CDN host.
pub(crate) fn sanity_hosts() -> SanityHosts {
    let api = SANITY_API_SUFFIXES[0];
    SanityHosts {
        api,
        cdn: sanity_cdn_host(api).unwrap(),
    }
}

/// The value of header `name`, when it is present and visible ASCII.
pub(crate) fn header<'r>(response: &'r TestResponse, name: &str) -> Option<&'r str> {
    response.headers.get(name)?.to_str().ok()
}

/// `p1.<dataset>`.
pub(crate) fn scope(dataset: &str) -> DatasetScope {
    DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

/// Creates dataset `p1.<name>` with `acl` (`p1` exists already; another
/// project's dataset is `data::lake::dataset_in`).
pub(crate) async fn dataset(store: &Store, name: &str, acl: AclMode) {
    let catalog = store.catalog();
    catalog
        .create_dataset(&scope(name), acl, None, "admin")
        .await
        .unwrap();
}

/// A `width`×`height` PNG with distinct pixels.
pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_fn(width, height, |x, y| {
        let channel = |v: u32| u8::try_from(v % 256).unwrap();
        image::Rgba([channel(x * 13), channel(y * 7), 99, 255])
    });
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}
