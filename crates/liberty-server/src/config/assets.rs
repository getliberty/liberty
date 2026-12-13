//! The asset storage flags: where uploaded bytes live
//! (`LIBERTY_BLOB_URL`), the URL asset documents name them under
//! (`LIBERTY_PUBLIC_CDN_URL`), and extra CDN-only hostnames
//! (`LIBERTY_CDN_HOSTS`). Both storage URLs or neither: uploads, the asset
//! CDN and blob garbage collection run only when both are set.

use std::num::NonZeroUsize;

use clap::Args;
use liberty_api::{HostConfig, HostConfigError, HostError, parse_host};
use liberty_assets::{
    BlobConfig, BlobConfigError, ObjectStoreBlobs, PublicCdnUrl, PublicCdnUrlError,
};

/// Where asset bytes live and the URL asset documents name them under:
/// shared by `serve` and `import` (one home for both flags).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct AssetStorageFlags {
    /// Object store URL for uploaded assets and blob garbage collection
    /// (`memory://`, `file:///path`, or `s3://bucket?...`). When unset,
    /// `serve` answers uploads and the asset CDN with 501 and runs no blob
    /// GC, and `import` refuses an archive that holds assets.
    #[arg(long, env = "LIBERTY_BLOB_URL", hide_env_values = true)]
    pub(crate) blob_url: Option<String>,
    /// The base URL clients load assets from (`https://cdn.example.com`):
    /// asset documents' `url` starts with it, never with the request's
    /// host. Required with `LIBERTY_BLOB_URL`.
    #[arg(long, env = "LIBERTY_PUBLIC_CDN_URL")]
    pub(crate) public_cdn_url: Option<String>,
}

/// `serve`'s asset flags: the storage, and the hostnames that serve it.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct AssetFlags {
    /// Where asset bytes live.
    #[command(flatten)]
    pub(crate) storage_flags: AssetStorageFlags,
    /// Comma-separated extra hostnames served exclusively as asset CDN hosts
    /// (`GET /images/…`, `GET /files/…`; every other route answers 404).
    /// Sanity API suffixes in `LIBERTY_API_SUFFIXES` bring their CDN hosts
    /// automatically, and the host of `LIBERTY_PUBLIC_CDN_URL` is added
    /// automatically when it does not already match an API host.
    #[arg(long, env = "LIBERTY_CDN_HOSTS", value_delimiter = ',')]
    pub(crate) cdn_hosts: Vec<String>,
}

/// Asset storage as the flags configure it.
#[derive(Debug, Clone)]
pub(crate) struct AssetStorage {
    /// Where the bytes live.
    pub(crate) blob: BlobConfig,
    /// What asset documents' URLs start with.
    pub(crate) cdn: PublicCdnUrl,
}

/// Asset storage, connected: what `AppStateBuilder::blob_storage` serves
/// uploads and the asset CDN from.
pub(crate) struct ConnectedAssets {
    /// The connected blob store.
    pub(crate) blobs: ObjectStoreBlobs,
    /// What asset documents' URLs start with.
    pub(crate) cdn: PublicCdnUrl,
    /// The cores the asset compute pool is sized for.
    pub(crate) cores: NonZeroUsize,
}

/// Why the asset storage flags are refused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AssetConfigError {
    /// `LIBERTY_BLOB_URL` is invalid.
    #[error("LIBERTY_BLOB_URL: {0}")]
    Blob(#[from] BlobConfigError),
    /// `LIBERTY_PUBLIC_CDN_URL` is invalid.
    #[error("LIBERTY_PUBLIC_CDN_URL: {0}")]
    Cdn(#[from] PublicCdnUrlError),
    /// `LIBERTY_BLOB_URL` is set without `LIBERTY_PUBLIC_CDN_URL`.
    #[error(
        "LIBERTY_BLOB_URL is set but LIBERTY_PUBLIC_CDN_URL is not: set both to serve asset \
         uploads (the public CDN URL is the base clients load assets from, e.g. \
         https://cdn.example.com), or neither"
    )]
    BlobWithoutCdn,
    /// `LIBERTY_PUBLIC_CDN_URL` is set without `LIBERTY_BLOB_URL`.
    #[error(
        "LIBERTY_PUBLIC_CDN_URL is set but LIBERTY_BLOB_URL is not: set both to serve asset \
         uploads (the blob URL is where uploaded bytes live, e.g. s3://bucket), or neither"
    )]
    CdnWithoutBlob,
}

/// Why the CDN host flags cannot be added to `HostConfig`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CdnHostsError {
    /// `LIBERTY_CDN_HOSTS` contains an invalid or overlapping hostname.
    #[error("LIBERTY_CDN_HOSTS: {0}")]
    Explicit(HostConfigError),
    /// `LIBERTY_PUBLIC_CDN_URL`'s host is not a valid CDN hostname.
    #[error("LIBERTY_PUBLIC_CDN_URL: {0}")]
    PublicUrlHost(HostConfigError),
}

impl AssetStorageFlags {
    /// The configured asset storage, or `Ok(None)` when neither flag is set.
    pub(crate) fn storage(&self) -> Result<Option<AssetStorage>, AssetConfigError> {
        let blob = self.blob_url.as_deref().map(BlobConfig::from_url);
        let cdn = self.public_cdn_url.as_deref().map(PublicCdnUrl::new);
        match (blob.transpose()?, cdn.transpose()?) {
            (None, None) => Ok(None),
            (Some(blob), Some(cdn)) => Ok(Some(AssetStorage { blob, cdn })),
            (Some(_), None) => Err(AssetConfigError::BlobWithoutCdn),
            (None, Some(_)) => Err(AssetConfigError::CdnWithoutBlob),
        }
    }
}

impl AssetFlags {
    /// The configured asset storage ([`AssetStorageFlags::storage`]).
    pub(crate) fn storage(&self) -> Result<Option<AssetStorage>, AssetConfigError> {
        self.storage_flags.storage()
    }

    /// Extends `hosts` with any explicit `LIBERTY_CDN_HOSTS` and, when
    /// `public_cdn` has a DNS hostname not already routed by `hosts` (so an
    /// API host like `localhost` stays an API host), adds that hostname as a
    /// CDN host too.
    pub(crate) fn apply_cdn_hosts(
        &self,
        hosts: HostConfig,
        public_cdn: Option<&PublicCdnUrl>,
    ) -> Result<HostConfig, CdnHostsError> {
        let hosts = hosts
            .with_cdn_hosts(&self.cdn_hosts)
            .map_err(CdnHostsError::Explicit)?;
        let Some(domain) = public_cdn.and_then(PublicCdnUrl::host_domain) else {
            return Ok(hosts);
        };
        if matches!(
            parse_host(domain, &hosts),
            Err(HostError::UnknownSuffix | HostError::InvalidProject(_))
        ) {
            hosts
                .with_cdn_hosts([domain])
                .map_err(CdnHostsError::PublicUrlHost)
        } else {
            Ok(hosts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(blob: Option<&str>, cdn: Option<&str>) -> AssetFlags {
        AssetFlags {
            storage_flags: AssetStorageFlags {
                blob_url: blob.map(str::to_owned),
                public_cdn_url: cdn.map(str::to_owned),
            },
            cdn_hosts: Vec::new(),
        }
    }

    #[test]
    fn missing_blob_config_fails_startup_with_actionable_message() {
        assert!(flags(None, None).storage().unwrap().is_none());
        let storage = flags(Some("memory://"), Some("https://cdn.example.com/"));
        let storage = storage.storage().unwrap().unwrap();
        assert_eq!(storage.cdn.as_str(), "https://cdn.example.com");
        let blob_only = flags(Some("memory://"), None).storage().unwrap_err();
        assert!(matches!(blob_only, AssetConfigError::BlobWithoutCdn));
        let message = blob_only.to_string();
        assert!(
            message.contains("LIBERTY_PUBLIC_CDN_URL is not"),
            "{message}"
        );
        assert!(message.contains("set both"), "{message}");
        let cdn_only = flags(None, Some("https://c.test")).storage().unwrap_err();
        assert!(matches!(cdn_only, AssetConfigError::CdnWithoutBlob));
        let message = cdn_only.to_string();
        assert!(message.contains("LIBERTY_BLOB_URL is not"), "{message}");
        assert!(message.contains("set both"), "{message}");
        let bad = flags(Some("memory://"), Some("ftp://cdn.test"));
        let message = bad.storage().unwrap_err().to_string();
        assert!(message.starts_with("LIBERTY_PUBLIC_CDN_URL: "), "{message}");
    }

    #[test]
    fn apply_cdn_hosts_adds_explicit_and_unmatched_public_cdn_host() {
        let base = HostConfig::new(["localhost", "api.example.test"]).unwrap();
        let public = PublicCdnUrl::new("https://cdn.example.test").unwrap();
        let mut f = flags(Some("memory://"), Some(public.as_str()));
        f.cdn_hosts = vec!["media.example.test".to_owned()];

        let hosts = f.apply_cdn_hosts(base.clone(), Some(&public)).unwrap();
        assert_eq!(
            hosts.cdn_hosts(),
            ["media.example.test", "cdn.example.test"]
        );

        // An API host like `https://localhost:7350` stays an API host and is
        // not added to `cdn_hosts`.
        let local_cdn = PublicCdnUrl::new("https://localhost:7350").unwrap();
        let local_flags = flags(Some("memory://"), Some(local_cdn.as_str()));
        let local = local_flags
            .apply_cdn_hosts(base.clone(), Some(&local_cdn))
            .unwrap();
        assert_eq!(local.cdn_hosts(), &[] as &[String]);

        // Passing an API suffix explicitly in LIBERTY_CDN_HOSTS is refused,
        // naming the variable.
        let mut overlap = flags(None, None);
        overlap.cdn_hosts = vec!["localhost".to_owned()];
        let err = overlap.apply_cdn_hosts(base, None).unwrap_err();
        assert!(err.to_string().starts_with("LIBERTY_CDN_HOSTS: "), "{err}");
    }

    #[test]
    fn apply_cdn_hosts_registers_hyphenated_and_multi_label_subdomains_and_refuses_bad_hosts() {
        let base = HostConfig::new(["localhost", "example.test"]).unwrap();
        for (url, expected) in [
            ("https://asset-cdn.localhost:7350", "asset-cdn.localhost"),
            ("https://assets.cdn.example.test", "assets.cdn.example.test"),
        ] {
            let public = PublicCdnUrl::new(url).unwrap();
            let f = flags(Some("memory://"), Some(url));
            let hosts = f.apply_cdn_hosts(base.clone(), Some(&public)).unwrap();
            assert_eq!(hosts.cdn_hosts(), [expected], "{url}");
        }

        let bad = PublicCdnUrl::new("https://bad_cdn.localhost:7350").unwrap();
        let bad_flags = flags(Some("memory://"), Some(bad.as_str()));
        let err = bad_flags.apply_cdn_hosts(base, Some(&bad)).unwrap_err();
        assert!(
            matches!(
                err,
                CdnHostsError::PublicUrlHost(HostConfigError::InvalidCdnHost(_))
            ),
            "{err:?}"
        );
    }
}
