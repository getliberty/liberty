//! The TLS flags: with a certificate and its key the server terminates TLS
//! itself and browsers get HTTP/2 (ALPN h2) without a reverse proxy;
//! without them it serves plain HTTP (decision
//! 2026-12-06-native-tls-and-http2). Both or neither: one alone is an error
//! naming both variables. The files are read once, at startup (the key's
//! bytes wiped once parsed), every failure names the variable, the file
//! and what is wrong with it, and the certificate's names and expiry are
//! logged (`leaf`).

use std::path::{Path, PathBuf};

use clap::Args;
use liberty_api::{TlsError, Transport};
use liberty_core::Clock as _;
use liberty_store::SystemClock;
use rustls_pki_types::pem::{self, PemObject as _};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use zeroize::Zeroizing;

use self::leaf::{Leaf, LeafError};

/// The certificate chain variable.
const CERT_VAR: &str = "LIBERTY_TLS_CERT";
/// The private key variable.
const KEY_VAR: &str = "LIBERTY_TLS_KEY";

/// Where the server's TLS certificate and key are.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct TlsFlags {
    /// PEM file with the server's certificate chain, leaf first. With
    /// `--tls-key`, the server serves TLS (HTTP/2 and HTTP/1.1, by ALPN).
    #[arg(long, env = CERT_VAR)]
    pub(crate) tls_cert: Option<PathBuf>,
    /// PEM file with the private key of the `--tls-cert` leaf.
    #[arg(long, env = KEY_VAR)]
    pub(crate) tls_key: Option<PathBuf>,
}

/// How the server is configured to serve connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransportConfig {
    /// Plain HTTP (HTTP/1 and h2c).
    Plain,
    /// TLS with the certificate chain and key in these PEM files.
    Tls { cert: PathBuf, key: PathBuf },
}

/// Why the TLS flags cannot be served.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TlsConfigError {
    #[error(
        "{set} is set but {missing} is not: set both {CERT_VAR} and {KEY_VAR} to serve TLS, or neither to serve plain HTTP"
    )]
    OnlyOne {
        set: &'static str,
        missing: &'static str,
    },
    #[error("{var}: cannot read {path}: {error}")]
    Read {
        var: &'static str,
        path: PathBuf,
        error: std::io::Error,
    },
    #[error("{var}: {path} is not a usable PEM file: {error}")]
    Pem {
        var: &'static str,
        path: PathBuf,
        error: pem::Error,
    },
    #[error("{CERT_VAR}: {path} holds no PEM certificate (`-----BEGIN CERTIFICATE-----`)")]
    NoCertificate { path: PathBuf },
    #[error("{CERT_VAR}: {path}: the first certificate cannot be read: {error}")]
    Leaf { path: PathBuf, error: LeafError },
    #[error("{CERT_VAR} {cert} and {KEY_VAR} {key}: {error}")]
    Identity {
        cert: PathBuf,
        key: PathBuf,
        error: TlsError,
    },
}

impl TlsFlags {
    /// The transport these flags configure.
    pub(crate) fn transport(&self) -> Result<TransportConfig, TlsConfigError> {
        match (&self.tls_cert, &self.tls_key) {
            (None, None) => Ok(TransportConfig::Plain),
            (Some(cert), Some(key)) => Ok(TransportConfig::Tls {
                cert: cert.clone(),
                key: key.clone(),
            }),
            (Some(_), None) => Err(TlsConfigError::OnlyOne {
                set: CERT_VAR,
                missing: KEY_VAR,
            }),
            (None, Some(_)) => Err(TlsConfigError::OnlyOne {
                set: KEY_VAR,
                missing: CERT_VAR,
            }),
        }
    }
}

impl TransportConfig {
    /// Reads the certificate and key (for TLS) into a [`Transport`], and
    /// logs what the certificate covers and until when.
    pub(crate) fn load(&self) -> Result<Transport, TlsConfigError> {
        let Self::Tls { cert, key } = self else {
            return Ok(Transport::Plain);
        };
        let chain = read_chain(cert)?;
        let leaf = Leaf::of(&chain[0]).map_err(|error| TlsConfigError::Leaf {
            path: cert.clone(),
            error,
        })?;
        // The PEM text holds the key: wiped when dropped. The parsed key
        // lives in the TLS configuration for the life of the process.
        let key_pem = Zeroizing::new(read(KEY_VAR, key)?);
        let private =
            PrivateKeyDer::from_pem_slice(&key_pem).map_err(|error| TlsConfigError::Pem {
                var: KEY_VAR,
                path: key.clone(),
                error,
            })?;
        let transport =
            Transport::tls(chain, private).map_err(|error| TlsConfigError::Identity {
                cert: cert.clone(),
                key: key.clone(),
                error,
            })?;
        leaf.log(SystemClock.now());
        Ok(transport)
    }
}

/// The certificates of the PEM file at `path`, in file order.
fn read_chain(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsConfigError> {
    let chain = CertificateDer::pem_slice_iter(&read(CERT_VAR, path)?)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TlsConfigError::Pem {
            var: CERT_VAR,
            path: path.to_owned(),
            error,
        })?;
    if chain.is_empty() {
        return Err(TlsConfigError::NoCertificate {
            path: path.to_owned(),
        });
    }
    Ok(chain)
}

fn read(var: &'static str, path: &Path) -> Result<Vec<u8>, TlsConfigError> {
    std::fs::read(path).map_err(|error| TlsConfigError::Read {
        var,
        path: path.to_owned(),
        error,
    })
}

mod leaf;
#[cfg(test)]
mod tests;
