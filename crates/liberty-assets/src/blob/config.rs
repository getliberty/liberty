//! [`BlobConfig`]: the blob store configuration, one URL
//! (`LIBERTY_BLOB_URL`) parsed into an `object_store` backend.
//!
//! - `memory://`: in-process (tests, throw-away dev servers).
//! - `file:///var/lib/liberty/blobs`: a local directory that must exist;
//!   writes are synced (file and directory) before they return.
//! - `s3://<bucket>?endpoint=http://127.0.0.1:59000&allow_http=true&region=…`:
//!   S3 or any S3-compatible store; the options are listed in `s3_url`.
//!   Credentials come from `LIBERTY_S3_ACCESS_KEY` and
//!   `LIBERTY_S3_SECRET_KEY` only.
//!
//! The store is built here rather than by `object_store::parse_url_opts`:
//! that function cannot take our HTTP connector (S3 would need `reqwest`),
//! silently drops unknown options, and would treat `https://…` URLs as
//! stores we do not support. No `AWS_*` variable is read. `user:password@`
//! is refused in every URL (URLs end up in logs), and no `Debug` output
//! holds a credential.

mod credentials;
mod s3_url;

use std::path::PathBuf;
use std::sync::Arc;

use ::object_store::RetryConfig;
use ::object_store::aws::AmazonS3Builder;
use ::object_store::local::LocalFileSystem;
use ::object_store::memory::InMemory;
use liberty_core::BlobTransportLimits;

use self::credentials::S3Credentials;
use self::s3_url::S3Url;
use super::object_store::{DerivedListing, DetachedAborts, HyperConnector, S3ClientPolicy, probe};
use super::{BlobConfigError, ObjectStoreBlobs};

/// The variable the blob store URL comes from, named in errors.
const URL_FIELD: &str = "LIBERTY_BLOB_URL";

/// A parsed blob store URL, ready to [`connect`](BlobConfig::connect).
#[derive(Debug, Clone)]
pub struct BlobConfig {
    backend: Backend,
}

#[derive(Debug, Clone)]
enum Backend {
    Memory,
    File(PathBuf),
    S3(S3Url),
}

impl BlobConfig {
    /// Parses a blob store URL. Refuses an unknown scheme or option, a
    /// repeated option, user info, and a credential in the URL.
    pub fn from_url(text: &str) -> Result<Self, BlobConfigError> {
        let url = url::Url::parse(text).map_err(|source| BlobConfigError::Url {
            field: URL_FIELD,
            source,
        })?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(BlobConfigError::UserinfoInUrl { field: URL_FIELD });
        }
        let backend = match url.scheme() {
            "memory" => {
                no_query(&url, "memory")?;
                if url.has_host() || !matches!(url.path(), "" | "/") {
                    return Err(BlobConfigError::MemoryTakesNoPath);
                }
                Backend::Memory
            }
            "file" => {
                no_query(&url, "file")?;
                Backend::File(
                    url.to_file_path()
                        .map_err(|()| BlobConfigError::FilePathInvalid)?,
                )
            }
            "s3" => Backend::S3(s3_url::parse(&url)?),
            other => return Err(BlobConfigError::UnsupportedScheme(other.to_owned())),
        };
        Ok(Self { backend })
    }

    /// Whether the store lives in this process (`memory://`): every
    /// [`connect`](Self::connect) builds a new, empty one, so a second
    /// client of the same store must share the first.
    pub fn is_in_process(&self) -> bool {
        matches!(self.backend, Backend::Memory)
    }

    /// Builds the store and checks it once: the directory or bucket
    /// exists and we may write and delete in it (an empty staging object
    /// is put and deleted). S3
    /// reads its credentials from `LIBERTY_S3_*` here, and its deadlines
    /// from `limits`.
    pub async fn connect(
        &self,
        limits: BlobTransportLimits,
    ) -> Result<ObjectStoreBlobs, BlobConfigError> {
        let backend = |error: ::object_store::Error| BlobConfigError::Backend(Box::new(error));
        let derived = match &self.backend {
            Backend::Memory | Backend::S3(_) => DerivedListing::Objects,
            Backend::File(_) => DerivedListing::Directories,
        };
        let store: Arc<dyn ::object_store::ObjectStore> = match &self.backend {
            Backend::Memory => Arc::new(InMemory::new()),
            Backend::File(root) => {
                let name = root.display().to_string();
                if !root.is_dir() {
                    return Err(BlobConfigError::BucketMissing(name));
                }
                let store = LocalFileSystem::new_with_prefix(root)
                    .map_err(backend)?
                    .with_automatic_cleanup(true)
                    .with_fsync(true);
                probe(&store, &name).await?;
                Arc::new(store)
            }
            Backend::S3(s3) => {
                let credentials = S3Credentials::from_env()?;
                let policy = S3ClientPolicy::new(
                    s3.schemes,
                    s3.proxy.clone(),
                    s3.ca_bundle.as_deref(),
                    limits,
                )?;
                let retry = RetryConfig {
                    max_retries: limits.max_retries,
                    retry_timeout: limits.retry_timeout,
                    ..RetryConfig::default()
                };
                let mut builder = AmazonS3Builder::new()
                    .with_retry(retry)
                    .with_bucket_name(&s3.bucket)
                    .with_http_connector(HyperConnector::new(policy))
                    .with_access_key_id(&credentials.key_id)
                    .with_secret_access_key(&credentials.secret);
                for (key, value) in &s3.builder {
                    builder = builder.with_config(*key, value);
                }
                let store = builder.build().map_err(backend)?;
                probe(&store, &s3.bucket).await?;
                Arc::new(store)
            }
        };
        Ok(ObjectStoreBlobs::new(
            store,
            DetachedAborts::new(limits.max_detached_aborts),
            derived,
        ))
    }
}

fn no_query(url: &url::Url, scheme: &'static str) -> Result<(), BlobConfigError> {
    match url.query_pairs().next() {
        Some((option, _)) => Err(BlobConfigError::UnknownOption {
            option: option.into_owned(),
            scheme,
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
