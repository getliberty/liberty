//! [`UreqClient`]: the OTLP exporters' HTTP client, over the `ureq` the
//! workspace already builds (rustls with ring, Mozilla roots): about half
//! the compile cost of `reqwest` and no runtime of its own. It blocks, which is what
//! the SDK wants: batch processors and the periodic reader export on their
//! own threads with `block_on`, never on Tokio.
//!
//! It counts delivered and failed exports, because the SDK's shutdown
//! returns `Ok` even when nothing was delivered (spike §3): the shutdown
//! report states the counts instead.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};

/// The largest OTLP response body read (a partial-success message is a
/// few hundred bytes).
const MAX_RESPONSE_BYTES: u64 = 1 << 20;

/// A blocking HTTP client for the OTLP exporters, counting outcomes.
#[derive(Debug)]
pub(crate) struct UreqClient {
    agent: ureq::Agent,
    delivered: AtomicU64,
    failed: AtomicU64,
}

/// Exports sent so far, by outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Deliveries {
    /// Answered with a 2xx status.
    pub(crate) delivered: u64,
    /// Not sent, not answered, or answered with another status.
    pub(crate) failed: u64,
}

impl UreqClient {
    /// A client whose every request, connect to last byte, ends within
    /// `timeout`. HTTP error statuses are answers, not errors: the
    /// exporter reads them (429 and 503 carry its retry advice).
    pub(crate) fn new(timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build()
            .new_agent();
        Self {
            agent,
            delivered: AtomicU64::new(0),
            failed: AtomicU64::new(0),
        }
    }

    /// The exports sent so far.
    pub(crate) fn deliveries(&self) -> Deliveries {
        Deliveries {
            delivered: self.delivered.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
        }
    }

    fn send(&self, request: Request<Bytes>) -> Result<Response<Bytes>, HttpError> {
        let (parts, body) = request.into_parts();
        let response = self.agent.run(Request::from_parts(parts, body.as_ref()))?;
        let (parts, mut body) = response.into_parts();
        let bytes = body.with_config().limit(MAX_RESPONSE_BYTES).read_to_vec()?;
        Ok(Response::from_parts(parts, Bytes::from(bytes)))
    }
}

#[async_trait]
impl HttpClient for UreqClient {
    async fn send_bytes(&self, request: Request<Bytes>) -> Result<Response<Bytes>, HttpError> {
        let response = self.send(request);
        let delivered = response
            .as_ref()
            .is_ok_and(|answer| answer.status().is_success());
        let counter = if delivered {
            &self.delivered
        } else {
            &self.failed
        };
        counter.fetch_add(1, Ordering::Relaxed);
        response
    }
}
