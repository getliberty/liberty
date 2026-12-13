//! What the served certificate covers and until when: logged once at
//! startup (info), with a warning when it expires within
//! [`EXPIRY_WARNING`] or has expired, so an operator sees a renewal coming
//! before browsers refuse the server.

use std::net::IpAddr;

use rustls_pki_types::CertificateDer;
use time::{Duration, OffsetDateTime};
use x509_parser::error::X509Error;
use x509_parser::prelude::{FromDer as _, GeneralName, X509Certificate};

/// How long before expiry the server warns at startup.
pub(super) const EXPIRY_WARNING: Duration = Duration::days(14);

/// The served leaf certificate: its names and its end of validity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Leaf {
    pub(super) names: Vec<String>,
    pub(super) not_after: OffsetDateTime,
}

/// Why the leaf certificate cannot be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LeafError {
    #[error("not DER-encoded X.509: {0}")]
    Der(x509_parser::nom::Err<X509Error>),
    #[error("its subject alternative names are malformed: {0}")]
    AltNames(X509Error),
}

/// How a certificate's end of validity compares with now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expiry {
    /// More than [`EXPIRY_WARNING`] left.
    Valid,
    /// Expires within [`EXPIRY_WARNING`].
    Soon,
    /// Already expired: browsers refuse it.
    Expired,
}

impl Leaf {
    /// The names (subject alternative names) and expiry of `der`.
    pub(super) fn of(der: &CertificateDer<'_>) -> Result<Self, LeafError> {
        let (_, cert) = X509Certificate::from_der(der).map_err(LeafError::Der)?;
        let names = match cert
            .subject_alternative_name()
            .map_err(LeafError::AltNames)?
        {
            Some(san) => san.value.general_names.iter().map(name).collect(),
            // No SAN extension: the certificate names no host (browsers
            // ignore the subject's common name); logged as an empty list.
            None => Vec::new(),
        };
        Ok(Self {
            names,
            not_after: cert.validity().not_after.to_datetime(),
        })
    }

    /// Where `self` stands at `now`.
    pub(super) fn expiry(&self, now: OffsetDateTime) -> Expiry {
        if self.not_after <= now {
            Expiry::Expired
        } else if self.not_after - now <= EXPIRY_WARNING {
            Expiry::Soon
        } else {
            Expiry::Valid
        }
    }

    /// Logs the names and expiry (info), and a warning when it is due.
    pub(super) fn log(&self, now: OffsetDateTime) {
        let (names, not_after) = (self.names.join(", "), self.not_after);
        tracing::info!(%names, %not_after, "serving TLS with this certificate");
        match self.expiry(now) {
            Expiry::Valid => {}
            Expiry::Soon => tracing::warn!(
                %not_after,
                "the TLS certificate expires within {} days: renew it and restart the server",
                EXPIRY_WARNING.whole_days()
            ),
            Expiry::Expired => tracing::warn!(
                %not_after,
                "the TLS certificate has expired: browsers refuse it; renew it and restart the server"
            ),
        }
    }
}

/// A subject alternative name as an operator writes it: a DNS name or an
/// IP address as is, anything else as the parser shows it.
fn name(general: &GeneralName<'_>) -> String {
    match general {
        GeneralName::DNSName(dns) => (*dns).to_owned(),
        GeneralName::IPAddress(bytes) => match **bytes {
            [a, b, c, d] => IpAddr::from([a, b, c, d]).to_string(),
            // Neither an IPv4 nor an IPv6 length: shown as parsed.
            _ if bytes.len() != 16 => general.to_string(),
            _ => {
                let mut v6 = [0; 16];
                v6.copy_from_slice(bytes);
                IpAddr::from(v6).to_string()
            }
        },
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use liberty_testkit::TestTls;
    use rustls_pki_types::pem::PemObject as _;

    use super::*;

    #[test]
    fn the_leaf_names_and_expiry_are_read() {
        let tls = TestTls::new(&["localhost", "127.0.0.1"]);
        let der = CertificateDer::from_pem_slice(tls.cert_pem.as_bytes()).unwrap();
        let leaf = Leaf::of(&der).unwrap();
        assert_eq!(leaf.names, ["localhost", "127.0.0.1"]);
        assert!(leaf.not_after > OffsetDateTime::now_utc());
    }

    #[test]
    fn expiry_warns_within_fourteen_days() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(1000);
        let leaf = |left: Duration| Leaf {
            names: Vec::new(),
            not_after: now + left,
        };
        assert_eq!(leaf(Duration::days(15)).expiry(now), Expiry::Valid);
        assert_eq!(leaf(EXPIRY_WARNING).expiry(now), Expiry::Soon);
        assert_eq!(leaf(Duration::hours(1)).expiry(now), Expiry::Soon);
        assert_eq!(leaf(Duration::ZERO).expiry(now), Expiry::Expired);
        assert_eq!(leaf(-Duration::days(1)).expiry(now), Expiry::Expired);
    }
}
