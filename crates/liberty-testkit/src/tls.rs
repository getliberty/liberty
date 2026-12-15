//! TLS for tests of the server's own TLS: a fresh self-signed certificate,
//! the server [`Transport`] serving it and a client configuration that
//! trusts exactly it.

use std::sync::Arc;

use liberty_api::{Transport, tls_alpn_protocols};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer};

/// More concurrent streams than a browser opens HTTP/1.1 connections per
/// origin: what the HTTP/2 regression tests open on one connection
/// (decision 2026-12-06-native-tls-and-http2).
pub const STREAMS_PAST_HTTP1_CAP: usize = 8;

/// A self-signed certificate and its key.
#[derive(Debug)]
pub struct TestTls {
    /// The certificate, PEM.
    pub cert_pem: String,
    /// Its private key, PKCS#8 PEM.
    pub key_pem: String,
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl TestTls {
    /// A fresh certificate for `names` (DNS names or IP addresses).
    pub fn new(names: &[&str]) -> Self {
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let certified =
            rcgen::generate_simple_self_signed(names).expect("rcgen issues a test certificate");
        Self {
            cert_pem: certified.cert.pem(),
            key_pem: certified.signing_key.serialize_pem(),
            cert: certified.cert.der().clone(),
            key: certified.signing_key.serialize_der(),
        }
    }

    /// The server transport serving this certificate.
    pub fn transport(&self) -> Transport {
        let key = PrivatePkcs8KeyDer::from(self.key.clone()).into();
        Transport::tls(vec![self.cert.clone()], key).expect("the test certificate and key match")
    }

    /// A client configuration that trusts only this certificate and offers
    /// the server's ALPN protocols (HTTP/2 first), as a browser does.
    pub fn client_config(&self) -> ClientConfig {
        let mut roots = RootCertStore::empty();
        roots
            .add(self.cert.clone())
            .expect("the test certificate is a valid root");
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("ring supports the default TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
        config.alpn_protocols = tls_alpn_protocols();
        config
    }
}
