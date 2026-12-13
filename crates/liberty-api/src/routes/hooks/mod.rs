//! Project webhooks on the global host, as `sanity hooks list|delete` and
//! the webhooks API call them (API
//! `v2025-08-04`). The `hook.*` catalog commands decide everything: the
//! grant, the settings, the SSRF guard, the sealed secret and the tenant.
//! - `handlers`: the hook handlers and the `{hook}` segment.
//! - `logs`: the delivery log's handlers.
//! - `endpoints`: the family's [`ENDPOINTS`] table.
//!
//! The delivery log (`…/<hook>/messages`, `…/<hook>/attempts`,
//! `…/attempts/<id>`) reads what the delivery worker records (decision
//! 2026-12-17-webhook-delivery).
//!
//! Human review: management auth, tenant ids, secrets, the SSRF guard.

mod endpoints;
mod handlers;
mod logs;

pub(super) use endpoints::ENDPOINTS;
