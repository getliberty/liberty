//! TLS termination: serves the CA-issued leaf to intercepted hosts and refuses
//! (and records) every other server name.

use std::sync::Arc;

use anyhow::Context as _;
use liberty_api::tls_alpn_protocols;
use rustls::{
    ServerConfig,
    crypto::ring,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use tokio_rustls::TlsAcceptor;

use super::access_log::AccessLog;
use crate::intercept::{hosts::HostPolicy, test_ca::TestCa};

/// The proxy's TLS acceptor, offering Liberty's ALPN protocols (HTTP/2
/// first, then HTTP/1.1), like the server's own TLS: Studio's listen
/// streams need HTTP/2.
pub(super) fn acceptor(ca: &TestCa, access_log: Arc<AccessLog>) -> anyhow::Result<TlsAcceptor> {
    let provider = Arc::new(ring::default_provider());
    let leaf = ca.issue_leaf()?;
    let key = CertifiedKey::from_der(leaf.chain, leaf.key, &provider)
        .context("loading the leaf certificate")?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("selecting TLS versions")?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SniGate {
            key: Arc::new(key),
            access_log,
        }));
    config.alpn_protocols = tls_alpn_protocols();
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Hands out the leaf only for server names it covers; answering `None` makes
/// rustls abort the handshake with an alert.
#[derive(Debug)]
struct SniGate {
    key: Arc<CertifiedKey>,
    access_log: Arc<AccessLog>,
}

impl ResolvesServerCert for SniGate {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        match hello.server_name() {
            Some(name) if HostPolicy::of(name).is_some_and(HostPolicy::is_served) => {
                Some(Arc::clone(&self.key))
            }
            Some(name) => {
                self.access_log.refused_host(name);
                None
            }
            None => {
                self.access_log
                    .log(format_args!("refused a TLS handshake without SNI"));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use camino::Utf8Path;
    use rustls_pki_types::ServerName;
    use tokio_rustls::TlsConnector;

    use super::acceptor;
    use crate::intercept::{
        PREVIEW_HOST, Refusals, TestCa, proxy::access_log::AccessLog, test_ca::load_or_create_ca,
    };

    async fn handshake(
        server: &tokio_rustls::TlsAcceptor,
        ca: &TestCa,
        host: &str,
    ) -> std::io::Result<()> {
        let config = ca.client_config().unwrap();
        let connector = TlsConnector::from(Arc::new(config));
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let name = ServerName::try_from(host.to_owned()).unwrap();
        let (client, server_res) =
            tokio::join!(connector.connect(name, client_io), server.accept(server_io));
        client?;
        server_res?;
        Ok(())
    }

    #[tokio::test]
    async fn loopback_api_requires_the_matching_ca_and_address() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let ca = load_or_create_ca(root).unwrap();
        let other = load_or_create_ca(&root.join("other")).unwrap();
        let liberty_api::Transport::Tls(tls) = ca.loopback_transport().unwrap() else {
            panic!("session API requires TLS");
        };
        handshake(&tls, &ca, "127.0.0.1").await.unwrap();
        assert!(handshake(&tls, &other, "127.0.0.1").await.is_err());
        assert!(handshake(&tls, &ca, PREVIEW_HOST).await.is_err());
    }

    #[tokio::test]
    async fn tls_accepts_preview_host_leaf_san_and_refuses_its_hosted_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let ca = load_or_create_ca(root).unwrap();
        let access_log = Arc::new(AccessLog::create(&root.join("access.log")).unwrap());
        let tls = acceptor(&ca, Arc::clone(&access_log)).unwrap();

        handshake(&tls, &ca, PREVIEW_HOST)
            .await
            .expect("leaf certificate SAN and SniGate must accept PREVIEW_HOST");

        let hosted = "ppsg7ml5.apicdn.sanity.io";
        assert!(
            handshake(&tls, &ca, hosted).await.is_err(),
            "{hosted} must be refused at TLS"
        );
        let refused: Vec<String> = access_log
            .refused_hosts()
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        assert_eq!(refused, [hosted]);
        let classified = Refusals::classify(refused);
        assert_eq!(classified.unexpected, Vec::<String>::new());
        assert_eq!(classified.expected.len(), 1);
    }
}
