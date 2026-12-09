//! [`S3ClientPolicy`]: everything the S3 transport reads, built once from
//! our configuration (the blob store URL and [`BlobTransportLimits`]). The
//! connector reads nothing else: not `object_store`'s `ClientOptions`, not
//! `AWS_*` or proxy environment variables.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use liberty_core::BlobTransportLimits;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject as _;

use crate::blob::BlobConfigError;

/// Whether plain `http://` endpoints are allowed (a local `RustFS`/MinIO);
/// HTTPS-only otherwise. Read from `allow_http` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::blob) enum Schemes {
    /// `https://` only.
    HttpsOnly,
    /// `https://` and `http://` (`allow_http=true`).
    AllowHttp,
}

/// How the S3 client connects: schemes, proxy, trust anchors, deadlines.
#[derive(Debug, Clone)]
pub(in crate::blob) struct S3ClientPolicy {
    pub(super) schemes: Schemes,
    /// An `http://` proxy every connection tunnels through (`CONNECT`).
    pub(super) proxy: Option<http::Uri>,
    /// TLS with ring, trusting the Mozilla roots and the configured bundle.
    pub(super) tls: Arc<ClientConfig>,
    pub(super) limits: BlobTransportLimits,
}

impl S3ClientPolicy {
    /// The policy of one store; reads `ca_bundle` (a PEM file) now, so a
    /// bad bundle fails at startup.
    pub(in crate::blob) fn new(
        schemes: Schemes,
        proxy: Option<http::Uri>,
        ca_bundle: Option<&Path>,
        limits: BlobTransportLimits,
    ) -> Result<Self, BlobConfigError> {
        let mut roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        if let Some(path) = ca_bundle {
            let refused =
                |source: Box<dyn std::error::Error + Send + Sync>| BlobConfigError::CaBundle {
                    path: path.to_owned(),
                    source,
                };
            let certificates = CertificateDer::pem_file_iter(path)
                .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                .map_err(|error| refused(Box::new(error)))?;
            if certificates.is_empty() {
                return Err(refused("the file holds no CERTIFICATE block".into()));
            }
            for certificate in certificates {
                roots
                    .add(certificate)
                    .map_err(|error| refused(Box::new(error)))?;
            }
        }
        let tls =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|error| BlobConfigError::Backend(Box::new(error)))?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Ok(Self {
            schemes,
            proxy,
            tls: Arc::new(tls),
            limits,
        })
    }

    /// The deadline from sending a request with a body of `body_bytes` to
    /// its response head: `response_timeout + body_bytes / min_upload_rate`,
    /// so a 5 MiB part gets 20 s more than an empty request at 256 KiB/s.
    pub(super) fn response_deadline(&self, body_bytes: usize) -> Duration {
        let rate = self.limits.min_upload_rate.get();
        let millis = (body_bytes as u64).saturating_mul(1000) / rate;
        self.limits
            .response_timeout
            .saturating_add(Duration::from_millis(millis))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use liberty_core::Limits;

    use super::{S3ClientPolicy, Schemes};
    use crate::blob::BlobConfigError;

    #[test]
    fn a_part_gets_time_for_its_bytes_at_the_minimum_rate() {
        let limits = Limits::DEFAULT.assets.blob;
        let policy = S3ClientPolicy::new(Schemes::HttpsOnly, None, None, limits).expect("policy");
        assert_eq!(policy.response_deadline(0), limits.response_timeout);
        let rate = usize::try_from(limits.min_upload_rate.get()).expect("fits");
        assert_eq!(
            policy.response_deadline(rate * 20),
            limits.response_timeout + Duration::from_secs(20)
        );
    }

    #[test]
    fn a_ca_bundle_without_certificates_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate\n").expect("write");
        let refused = S3ClientPolicy::new(
            Schemes::HttpsOnly,
            None,
            Some(&empty),
            Limits::DEFAULT.assets.blob,
        );
        assert!(matches!(refused, Err(BlobConfigError::CaBundle { .. })));
        let missing = S3ClientPolicy::new(
            Schemes::HttpsOnly,
            None,
            Some(&dir.path().join("missing.pem")),
            Limits::DEFAULT.assets.blob,
        );
        assert!(matches!(missing, Err(BlobConfigError::CaBundle { .. })));
    }
}
