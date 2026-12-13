//! [`OtlpHeaders`]: the headers every OTLP export sends (typically an API
//! key), parsed from the `OTEL_EXPORTER_OTLP_HEADERS` format: comma-separated
//! `key=value` pairs, values percent-encoded (W3C Baggage without
//! properties; OTLP exporter spec).
//!
//! **Security (human review):** the exporter drops a header it cannot send
//! without a word (`opentelemetry-otlp` `exporter/http/mod.rs`, a
//! `filter_map`), so a typo would silently send no API key. We check every
//! entry with the same `http` parsers the exporter uses and fail startup
//! naming the entry; values are secrets, so no error and no `Debug` shows
//! one, nor a key that failed to parse as a header name.

use std::collections::HashMap;
use std::fmt;

use http::{HeaderName, HeaderValue};
use percent_encoding::percent_decode_str;

/// Checked export headers: each name a valid [`HeaderName`], each value
/// accepted by [`HeaderValue::from_str`] (what the exporter checks).
/// `Debug` shows the names only.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OtlpHeaders(Vec<(HeaderName, String)>);

/// Why the headers text is unusable. Names an entry's position, or the
/// header name once it parsed as one, never a value: a key that is not a
/// header name may be a credential pasted whole (`Authorization: Basic
/// <token>`), so only its position is shown.
#[derive(Debug, thiserror::Error)]
pub(crate) enum HeadersError {
    /// An entry without `=` (counted from 1).
    #[error("entry {entry} is not key=value")]
    MissingEquals {
        /// The entry's position.
        entry: usize,
    },
    /// A key that is not an HTTP header name (counted from 1).
    #[error("entry {entry}: the key is not a valid HTTP header name")]
    InvalidName {
        /// The entry's position.
        entry: usize,
        /// The `http` crate's refusal (holds no input).
        source: http::header::InvalidHeaderName,
    },
    /// A value that is not percent-encoded UTF-8.
    #[error("the value of {key:?} is not UTF-8 once percent-decoded")]
    ValueNotUtf8 {
        /// The header name.
        key: String,
        /// Where the bytes stop being UTF-8 (holds no input).
        source: std::str::Utf8Error,
    },
    /// A decoded value that is not a header value (control characters,
    /// non-ASCII).
    #[error("the value of {key:?} is not a valid HTTP header value once percent-decoded")]
    InvalidValue {
        /// The header name.
        key: String,
        /// The `http` crate's refusal (holds no input).
        source: http::header::InvalidHeaderValue,
    },
    /// The same header twice (names are case-insensitive).
    #[error("{key:?} is given twice")]
    Duplicate {
        /// The header name.
        key: String,
    },
}

impl OtlpHeaders {
    /// Parses `text`; empty entries (a trailing comma) are skipped.
    pub(crate) fn parse(text: &str) -> Result<Self, HeadersError> {
        let mut headers: Vec<(HeaderName, String)> = Vec::new();
        let entries = text.split(',').map(str::trim).enumerate();
        for (index, entry) in entries.filter(|(_, entry)| !entry.is_empty()) {
            let position = index + 1;
            let (key, value) = entry
                .split_once('=')
                .ok_or(HeadersError::MissingEquals { entry: position })?;
            let name = HeaderName::from_bytes(key.trim().as_bytes()).map_err(|source| {
                HeadersError::InvalidName {
                    entry: position,
                    source,
                }
            })?;
            let key = || name.as_str().to_owned();
            let decoded = percent_decode_str(value.trim())
                .decode_utf8()
                .map_err(|source| HeadersError::ValueNotUtf8 { key: key(), source })?;
            HeaderValue::from_str(&decoded)
                .map_err(|source| HeadersError::InvalidValue { key: key(), source })?;
            if headers.iter().any(|(seen, _)| *seen == name) {
                return Err(HeadersError::Duplicate { key: key() });
            }
            headers.push((name, decoded.into_owned()));
        }
        Ok(Self(headers))
    }

    /// The headers in the form the OTLP exporter takes; it re-parses each
    /// with the same parsers, so none is dropped.
    pub(crate) fn to_map(&self) -> HashMap<String, String> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.clone()))
            .collect()
    }
}

impl fmt::Debug for OtlpHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set()
            .entries(self.0.iter().map(|(name, _)| name.as_str()))
            .finish()
    }
}
