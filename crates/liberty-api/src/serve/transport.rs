//! [`Transport`]: how the server's connections arrive, plain HTTP (HTTP/1
//! and h2c) or TLS. Over TLS, ALPN offers HTTP/2 first, since browsers
//! speak HTTP/2 only over TLS (decision 2026-12-06-native-tls-and-http2).
//! The protocol is still told apart by the connection's first bytes
//! (`preface`), so ALPN only steers clients.

use std::fmt;
use std::sync::Arc;

use http::{HeaderMap, uri::Scheme};
use rustls::ServerConfig;
use rustls::crypto::ring;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

use crate::admission::peer::ClientAddress;

/// The ALPN protocols a TLS server of Liberty offers, most preferred
/// first (RFC 7301 ids).
const TLS_ALPN_PROTOCOLS: [&[u8]; 2] = [b"h2", b"http/1.1"];

/// The ALPN protocols a TLS server of Liberty offers, HTTP/2 first, in
/// the form rustls configurations take: the one list (the intercept proxy
/// of the test harness offers the same).
pub fn tls_alpn_protocols() -> Vec<Vec<u8>> {
    TLS_ALPN_PROTOCOLS.map(<[u8]>::to_vec).to_vec()
}

/// How connections are served.
#[derive(Clone)]
pub enum Transport {
    /// Plain HTTP: HTTP/1 and h2c on the same port (behind a reverse proxy
    /// that terminates TLS, or for local tools).
    Plain,
    /// TLS with the server's certificate, then HTTP/2 or HTTP/1.1.
    Tls(TlsAcceptor),
}

/// Why a certificate chain and key are not a usable TLS identity.
#[derive(Debug, thiserror::Error)]
#[error("the TLS certificate and key are not usable together: {0}")]
pub struct TlsError(#[from] rustls::Error);

impl Transport {
    /// TLS with `chain` (leaf first) and its private `key`, offering
    /// [`tls_alpn_protocols`]; fails when the key does not match the leaf
    /// or is of an unsupported kind.
    pub fn tls(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, TlsError> {
        let mut config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        config.alpn_protocols = tls_alpn_protocols();
        Ok(Self::Tls(TlsAcceptor::from(Arc::new(config))))
    }

    /// The URI scheme clients use for this transport.
    pub fn scheme(&self) -> Scheme {
        match self {
            Self::Plain => Scheme::HTTP,
            Self::Tls(_) => Scheme::HTTPS,
        }
    }
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain => f.write_str("Plain"),
            Self::Tls(_) => f.write_str("Tls"),
        }
    }
}

/// The request scheme used for public login URLs and request traces.
/// The transport still owns TLS negotiation and connection security.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionScheme(pub(crate) Scheme);

impl ConnectionScheme {
    /// Only a recognized forwarding hop may advertise TLS termination.
    /// A proxy must overwrite the field with a single value. Never downgrade
    /// native TLS or infer a host from forwarding headers. Human review: auth.
    pub(super) fn for_request(&self, client: ClientAddress, headers: &HeaderMap) -> Self {
        if self.0 == Scheme::HTTP && matches!(client, ClientAddress::Forwarded(_)) {
            let mut values = headers.get_all("x-forwarded-proto").iter();
            if let Some(proto) = values.next()
                && proto.as_bytes().eq_ignore_ascii_case(b"https")
                && values.next().is_none()
            {
                return Self(Scheme::HTTPS);
            }
        }
        self.clone()
    }
}
