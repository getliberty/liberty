//! The store the sweeper deletes through ([`deleter_store`]) and its client
//! budgets ([`gc_transport_limits`]), so that no delete request outlives
//! `gc_delete_deadline` on the client (human review; why it matters:
//! `abandonment_age` in `liberty-store/src/assets/gc_release.rs` and the
//! M4 A6 decision, "Late object deletes").
//!
//! # What holds, exactly
//!
//! - **Per attempt:** at most `response_timeout`, which is cut to
//!   `deadline − connect_timeout`. Connecting runs inside the connector's
//!   response deadline (`S3ClientPolicy::response_deadline` wraps the whole
//!   `client.request`, the TCP connect included), and a delete or a listing
//!   sends no body, so nothing stretches it.
//! - **Per request, retries included:** no retry starts once
//!   `retry_timeout` has passed since the first attempt, and that window is
//!   cut to `deadline − (connect_timeout + response_timeout)`, so the last
//!   attempt starts within it and ends `response_timeout` later. On top of
//!   that comes `object_store`'s backoff sleep before a retry (its default,
//!   which our configuration does not set). Reading a response body
//!   (a listing page, a bulk-delete result) is bounded per frame by
//!   `read_idle_timeout`, cut to the deadline, not in total.
//! - **The whole deletion** (a listing, a bulk delete of derivatives, the
//!   original's delete) is bounded only by the catalog's `timeout_at` at the
//!   deadline, which drops the future and so the request in flight.

use std::time::Duration;

use liberty_core::{BlobTransportLimits, Limits};

use crate::blob::{BlobConfig, BlobConfigError, ObjectStoreBlobs};

/// `transport` with its per-request deadlines cut to fit within `deadline`
/// (see the module docs for what that bounds). Values already inside are
/// kept: with the defaults only the retry window changes
/// (`budgets_already_inside_the_deadline_are_kept`).
pub fn gc_transport_limits(
    transport: BlobTransportLimits,
    deadline: Duration,
) -> BlobTransportLimits {
    let connect_timeout = transport.connect_timeout.min(deadline / 4);
    let response_timeout = transport
        .response_timeout
        .min(deadline.saturating_sub(connect_timeout));
    BlobTransportLimits {
        connect_timeout,
        response_timeout,
        read_idle_timeout: transport.read_idle_timeout.min(deadline),
        retry_timeout: transport
            .retry_timeout
            .min(deadline.saturating_sub(connect_timeout + response_timeout)),
        ..transport
    }
}

/// The store the sweeper deletes through: `uploads` itself for an
/// in-process store (a second `connect` would build a second, empty one)
/// or when the GC budgets equal the upload budgets; otherwise a second
/// client of the same store, connected with [`gc_transport_limits`].
pub async fn deleter_store(
    config: &BlobConfig,
    uploads: &ObjectStoreBlobs,
    limits: &Limits,
) -> Result<ObjectStoreBlobs, BlobConfigError> {
    let transport = limits.assets.blob;
    let gc = gc_transport_limits(transport, limits.assets.gc_delete_deadline);
    if config.is_in_process() || gc == transport {
        return Ok(uploads.clone());
    }
    config.connect(gc).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use liberty_core::Limits;

    use super::gc_transport_limits;

    #[test]
    fn every_request_deadline_fits_within_the_gc_deadline() {
        let transport = Limits::DEFAULT.assets.blob;
        let deadline = Duration::from_secs(8);
        let limits = gc_transport_limits(transport, deadline);
        assert!(limits.response_timeout <= deadline.saturating_sub(limits.connect_timeout));
        assert!(
            limits.retry_timeout + limits.response_timeout + limits.connect_timeout <= deadline
        );
        assert!(limits.read_idle_timeout <= deadline);
    }

    #[test]
    fn budgets_already_inside_the_deadline_are_kept() {
        let transport = Limits::DEFAULT.assets.blob;
        let deadline = Limits::DEFAULT.assets.gc_delete_deadline;
        let limits = gc_transport_limits(transport, deadline);
        assert_eq!(limits.connect_timeout, transport.connect_timeout);
        assert_eq!(limits.response_timeout, transport.response_timeout);
        assert_eq!(limits.read_idle_timeout, transport.read_idle_timeout);
        assert_eq!(
            limits.retry_timeout,
            deadline.saturating_sub(transport.connect_timeout + transport.response_timeout)
        );
    }
}
