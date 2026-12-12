//! [`ActiveRequests`]: `http.server.active_requests` (HTTP semconv,
//! Development) by `http.request.method` and `url.scheme`, kept as one
//! atomic per (method, scheme) pair. A request adds one when
//! `record_http` starts it and its [`Active`] guard takes it back when
//! the response head is returned or the request is dropped (a client that
//! went away); the server's collection callback reads the counts
//! ([`ActiveRequests::observe`]). Two relaxed atomic adds per request, no
//! lock, no allocation, no attribute lookup on the request path.

use std::sync::atomic::{AtomicI64, Ordering};

use http::Method;
use http::uri::Scheme;
use liberty_core::telemetry::AttributeKey;

use super::record::KNOWN_METHODS;
use crate::telemetry::{Attribute, AttributeValue};

/// The `http.request.method` values: the known methods, then `_OTHER`.
const METHODS: usize = KNOWN_METHODS.len() + 1;

/// The `url.scheme` values of the server's own connections.
const SCHEMES: [&str; 2] = ["http", "https"];

/// The requests in progress, per method and scheme.
#[derive(Debug, Default)]
pub struct ActiveRequests {
    counts: [[AtomicI64; SCHEMES.len()]; METHODS],
}

impl ActiveRequests {
    /// Counts a request with `method` over `scheme` as active until the
    /// returned guard is dropped.
    pub(crate) fn enter(&self, method: &Method, scheme: Option<&Scheme>) -> Active<'_> {
        let count = &self.counts[method_index(method)][scheme_index(scheme)];
        count.fetch_add(1, Ordering::Relaxed);
        Active(count)
    }

    /// Emits every (method, scheme) pair's count, 0 included, so a series
    /// that drops to 0 reads 0, never absent: a fixed 20 series.
    /// `O(methods × schemes)`; never allocates.
    pub fn observe(&self, emit: &mut dyn FnMut(i64, &[Attribute])) {
        for (method, row) in self.counts.iter().enumerate() {
            for (scheme, count) in row.iter().enumerate() {
                let value = count.load(Ordering::Relaxed);
                emit(value, &[method_attribute(method), scheme_attribute(scheme)]);
            }
        }
    }
}

/// One active request: dropping it ends it.
#[derive(Debug)]
pub(crate) struct Active<'a>(&'a AtomicI64);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn method_index(method: &Method) -> usize {
    KNOWN_METHODS
        .iter()
        .position(|known| known == method)
        .unwrap_or(KNOWN_METHODS.len())
}

/// The connection's scheme; a request without one (a test router, no
/// connection) counts as plain `http`.
fn scheme_index(scheme: Option<&Scheme>) -> usize {
    usize::from(scheme == Some(&Scheme::HTTPS))
}

fn method_attribute(index: usize) -> Attribute {
    let name = KNOWN_METHODS
        .get(index)
        .map_or("_OTHER", |method| method.as_str());
    Attribute {
        key: AttributeKey::HttpRequestMethod,
        value: AttributeValue::Static(name),
    }
}

fn scheme_attribute(index: usize) -> Attribute {
    Attribute {
        key: AttributeKey::UrlScheme,
        value: AttributeValue::Static(SCHEMES[index]),
    }
}

#[cfg(test)]
mod tests {
    use http::Method;
    use http::uri::Scheme;

    use super::ActiveRequests;
    use crate::telemetry::{Attribute, AttributeValue};

    fn counts(active: &ActiveRequests) -> Vec<(&'static str, &'static str, i64)> {
        let mut seen = Vec::new();
        active.observe(&mut |value, attributes: &[Attribute]| {
            let [method, scheme] = attributes else {
                panic!("two attributes: {attributes:?}");
            };
            let (AttributeValue::Static(method), AttributeValue::Static(scheme)) =
                (method.value, scheme.value)
            else {
                panic!("static values: {attributes:?}");
            };
            if value != 0 {
                seen.push((method, scheme, value));
            }
        });
        seen
    }

    #[test]
    fn a_request_is_active_until_its_guard_drops() {
        let active = ActiveRequests::default();
        let get = active.enter(&Method::GET, Some(&Scheme::HTTPS));
        let other = active.enter(&Method::from_bytes(b"PURGE").unwrap(), None);
        let second = active.enter(&Method::GET, Some(&Scheme::HTTPS));
        assert_eq!(
            counts(&active),
            [("GET", "https", 2), ("_OTHER", "http", 1)]
        );
        drop((get, other, second));
        assert_eq!(counts(&active), []);
    }
}
