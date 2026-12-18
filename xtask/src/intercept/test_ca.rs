//! The harness's certificate authority: created once, persisted so its public
//! key (and so the SPKI hash Chromium is told to trust) is stable across runs,
//! and used to issue the proxy's leaf certificate.

use anyhow::Context as _;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use camino::Utf8Path;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PublicKeyData as _,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
use sha2::{Digest as _, Sha256};

use super::hosts::{InterceptedHost, PREVIEW_HOST};

/// File name of the CA certificate (PEM) inside the intercept directory; this is
/// the file `NODE_EXTRA_CA_CERTS` points at.
pub const CA_CERT_FILE: &str = "ca.pem";
/// File name of the CA private key (PEM) inside the intercept directory.
const CA_KEY_FILE: &str = "ca.key";

/// The test CA, PEM-encoded.
#[derive(Clone, Debug)]
pub struct TestCa {
    pub cert_pem: String,
    pub key_pem: String,
    /// Base64 SHA-256 of the CA's `SubjectPublicKeyInfo`, as Chromium's
    /// `--ignore-certificate-errors-spki-list` expects it.
    pub spki_sha256_b64: String,
}

/// A certificate chain (leaf first, then the CA) with the leaf's private key.
pub(super) struct LeafCertificate {
    pub(super) chain: Vec<CertificateDer<'static>>,
    pub(super) key: PrivateKeyDer<'static>,
}

/// Loads the CA from `dir` (`ca.pem` and `ca.key`), creating and persisting a
/// new one when either file is missing.
pub fn load_or_create_ca(dir: &Utf8Path) -> anyhow::Result<TestCa> {
    let cert_path = dir.join(CA_CERT_FILE);
    let key_path = dir.join(CA_KEY_FILE);
    if !(cert_path.is_file() && key_path.is_file()) {
        let key = KeyPair::generate().context("generating the test CA key")?;
        let cert = ca_params()
            .self_signed(&key)
            .context("self-signing the test CA")?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
        std::fs::write(&key_path, key.serialize_pem())
            .with_context(|| format!("writing {key_path}"))?;
        std::fs::write(&cert_path, cert.pem()).with_context(|| format!("writing {cert_path}"))?;
    }
    let cert_pem =
        std::fs::read_to_string(&cert_path).with_context(|| format!("reading {cert_path}"))?;
    let key_pem =
        std::fs::read_to_string(&key_path).with_context(|| format!("reading {key_path}"))?;
    let key = KeyPair::from_pem(&key_pem).with_context(|| format!("parsing {key_path}"))?;
    let spki_sha256_b64 = STANDARD.encode(Sha256::digest(key.subject_public_key_info()));
    Ok(TestCa {
        cert_pem,
        key_pem,
        spki_sha256_b64,
    })
}

impl TestCa {
    /// Issues a fresh leaf certificate for every intercepted host pattern.
    pub(super) fn issue_leaf(&self) -> anyhow::Result<LeafCertificate> {
        let names: Vec<String> = InterceptedHost::all()
            .flat_map(InterceptedHost::dns_patterns)
            .chain(std::iter::once(PREVIEW_HOST.to_owned()))
            .collect();
        self.issue(names)
    }

    /// The API leaf is valid only for the loopback listener. It never
    /// shares a private key with the browser-facing proxy.
    pub(crate) fn loopback_transport(&self) -> anyhow::Result<liberty_api::Transport> {
        let leaf = self.issue(vec![std::net::Ipv4Addr::LOCALHOST.to_string()])?;
        liberty_api::Transport::tls(leaf.chain, leaf.key).context("configuring loopback TLS")
    }

    /// This client has no system or browser roots.
    pub(super) fn client_config(&self) -> anyhow::Result<rustls::ClientConfig> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.certificate()?)?;
        Ok(
            rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    }

    fn certificate(&self) -> anyhow::Result<CertificateDer<'static>> {
        CertificateDer::from_pem_slice(self.cert_pem.as_bytes())
            .context("parsing the test CA certificate")
    }

    fn issue(&self, names: Vec<String>) -> anyhow::Result<LeafCertificate> {
        let ca_key = KeyPair::from_pem(&self.key_pem).context("parsing the test CA key")?;
        let ca_cert = self.certificate()?;
        let issuer = Issuer::from_ca_cert_der(&ca_cert, ca_key)
            .context("reading the persisted test CA issuer")?;

        let mut params = CertificateParams::new(names).context("building the leaf names")?;
        params.distinguished_name = distinguished_name("Liberty intercept proxy");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let key = KeyPair::generate().context("generating the leaf key")?;
        let leaf = params
            .signed_by(&key, &issuer)
            .context("signing the leaf certificate")?;

        Ok(LeafCertificate {
            chain: vec![leaf.der().clone(), ca_cert],
            key: PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        })
    }
}

/// Defaults for new authorities only. Existing installs keep their own subject.
fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = distinguished_name("Liberty test CA (local testing only)");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
}

fn distinguished_name(common_name: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::OrganizationName, "Liberty");
    name.push(DnType::CommonName, common_name);
    name
}

#[cfg(test)]
mod tests {
    use rustls::client::{WebPkiServerVerifier, danger::ServerCertVerifier as _};
    use rustls::pki_types::UnixTime;

    use super::*;

    #[test]
    fn leaf_uses_the_persisted_ca_subject() {
        let mut params = ca_params();
        params.distinguished_name = distinguished_name("Existing local issuer");
        let key = KeyPair::generate().unwrap();
        let certificate = params.self_signed(&key).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::write(root.join(CA_CERT_FILE), certificate.pem()).unwrap();
        std::fs::write(root.join(CA_KEY_FILE), key.serialize_pem()).unwrap();
        let ca = load_or_create_ca(root).unwrap();
        let leaf = ca.issue_leaf().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate.der().clone()).unwrap();
        WebPkiServerVerifier::builder(roots.into())
            .build()
            .unwrap()
            .verify_server_cert(
                &leaf.chain[0],
                &[],
                &PREVIEW_HOST.try_into().unwrap(),
                &[],
                UnixTime::now(),
            )
            .unwrap();
    }
}
