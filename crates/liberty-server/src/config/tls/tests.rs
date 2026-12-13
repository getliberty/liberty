use std::path::PathBuf;

use liberty_api::Transport;
use liberty_testkit::TestTls;

use super::{TlsConfigError, TlsFlags, TransportConfig};

/// A self-signed `localhost` certificate and its key, as PEM.
fn identity() -> (String, String) {
    let tls = TestTls::new(&["localhost"]);
    (tls.cert_pem, tls.key_pem)
}

/// Writes `cert` and `key` into `dir`; the TLS config of the two files.
fn files(dir: &tempfile::TempDir, cert: &str, key: &str) -> TransportConfig {
    let (cert_path, key_path) = (dir.path().join("cert.pem"), dir.path().join("key.pem"));
    std::fs::write(&cert_path, cert).unwrap();
    std::fs::write(&key_path, key).unwrap();
    TransportConfig::Tls {
        cert: cert_path,
        key: key_path,
    }
}

fn flags(cert: Option<&str>, key: Option<&str>) -> TlsFlags {
    TlsFlags {
        tls_cert: cert.map(PathBuf::from),
        tls_key: key.map(PathBuf::from),
    }
}

#[test]
fn both_or_neither_flag_is_needed() {
    assert_eq!(
        flags(None, None).transport().unwrap(),
        TransportConfig::Plain
    );
    assert_eq!(
        flags(Some("c.pem"), Some("k.pem")).transport().unwrap(),
        TransportConfig::Tls {
            cert: "c.pem".into(),
            key: "k.pem".into()
        }
    );
    for (cert, key, set) in [
        (Some("c.pem"), None, "LIBERTY_TLS_CERT"),
        (None, Some("k.pem"), "LIBERTY_TLS_KEY"),
    ] {
        let error = flags(cert, key).transport().unwrap_err();
        let message = error.to_string();
        assert!(
            message.starts_with(&format!("{set} is set but")),
            "{message}"
        );
        assert!(
            message.contains("LIBERTY_TLS_CERT") && message.contains("LIBERTY_TLS_KEY"),
            "{message}"
        );
    }
}

#[test]
fn a_certificate_and_its_key_load_as_tls() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = identity();
    let transport = files(&dir, &cert, &key).load().unwrap();
    assert!(matches!(transport, Transport::Tls(_)), "{transport:?}");
    assert!(matches!(
        TransportConfig::Plain.load().unwrap(),
        Transport::Plain
    ));
}

#[test]
fn a_missing_file_is_named_with_its_variable() {
    let config = TransportConfig::Tls {
        cert: "/nonexistent/cert.pem".into(),
        key: "/nonexistent/key.pem".into(),
    };
    let message = config.load().unwrap_err().to_string();
    assert!(
        message.starts_with("LIBERTY_TLS_CERT: cannot read /nonexistent/cert.pem: "),
        "{message}"
    );
}

#[test]
fn a_file_without_pem_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = identity();
    let error = files(&dir, "not a certificate", &key).load().unwrap_err();
    assert!(
        matches!(error, TlsConfigError::NoCertificate { .. }),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("cert.pem holds no PEM certificate")
    );
    let error = files(&dir, &cert, "not a key").load().unwrap_err();
    let message = error.to_string();
    assert!(message.starts_with("LIBERTY_TLS_KEY: "), "{message}");
    assert!(
        message.contains("key.pem is not a usable PEM file"),
        "{message}"
    );
}

#[test]
fn a_key_of_another_certificate_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, _) = identity();
    let (_, other_key) = identity();
    let error = files(&dir, &cert, &other_key).load().unwrap_err();
    assert!(matches!(error, TlsConfigError::Identity { .. }), "{error}");
    assert!(error.to_string().contains("not usable together"), "{error}");
}
