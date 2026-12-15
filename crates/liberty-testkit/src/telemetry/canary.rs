//! Synthetic credentials and content for redaction tests. The marker uses
//! only unreserved URL characters so path and JSON encoding preserve it.

use std::fmt::Write as _;
use std::sync::LazyLock;

/// Marker for request content, credentials and exporter configuration.
pub const CANARY: &str = "cnry7Qx9Zp4Lw2Vt";

/// The synthetic dev credential used by [`headers`].
pub fn token() -> String {
    format!("{CANARY}-dev-token-0123456789")
}

/// A bearer token, session cookie and deliberately oversized request id.
pub fn headers() -> [(&'static str, &'static str); 3] {
    static HEADERS: LazyLock<[(&str, String); 3]> = LazyLock::new(|| {
        [
            ("authorization", format!("Bearer {}", token())),
            ("cookie", format!("sanitySession={CANARY}; other={CANARY}")),
            (
                "x-request-id",
                format!("{CANARY}{}", "r".repeat(300 - CANARY.len())),
            ),
        ]
    });
    HEADERS
        .each_ref()
        .map(|(key, value)| (*key, value.as_str()))
}

/// Fail on a text or hexadecimal leak in either case. Report the failed
/// signal without echoing its potentially sensitive contents.
#[track_caller]
pub fn assert_absent(signal: &'static str, text: &str) {
    assert!(!contains(text), "sensitive marker in {signal}");
}

fn contains(text: &str) -> bool {
    static FORMS: LazyLock<[String; 2]> = LazyLock::new(|| {
        let mut hex = String::with_capacity(CANARY.len() * 2);
        for byte in CANARY.bytes() {
            assert_eq!(write!(hex, "{byte:02x}"), Ok(()));
        }
        [CANARY.to_ascii_lowercase(), hex]
    });
    let text = text.to_ascii_lowercase();
    FORMS.iter().any(|form| text.contains(form))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canary_matches_headers_and_hex_encoded_byte_fields() {
        let headers = headers();
        assert_eq!(headers[2].1.len(), 300);
        for (_, value) in headers {
            assert!(contains(value));
            assert!(contains(&value.to_ascii_lowercase()));
        }
        let bytes = format!("{:02X?}", CANARY.as_bytes()).replace(", ", "");
        assert!(contains(&bytes));
        assert!(!contains("ok"));
    }
}
