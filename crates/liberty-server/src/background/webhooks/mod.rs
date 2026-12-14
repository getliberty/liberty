//! Webhook delivery (decision `2026-12-17-webhook-delivery`): two
//! periodic workers over the store's outbox (`WebhookOutbox`).
//!
//! - `enqueue`: [`WebhookEnqueue`], the committed transaction log turned
//!   into messages, per dataset, behind a cursor.
//! - `evaluate`: which hooks one transaction fires, and their bodies.
//! - `deliver`: [`WebhookDelivery`], due messages sent and recorded.
//! - `transport`: one attempt over the network, connecting only to the
//!   addresses the network policy allowed for it.
//! - `profiles`: the opened hooks each worker reuses.
//! - `request`: one attempt's request from its message ([`request::RequestError`]).
//! - `rows`: one enqueue pass's messages, inserted at its end.
//! - `wiring`: [`WebhookWiring`] and [`workers`], both workers built.
//!
//! Telemetry: the workers' pass metrics (`liberty.worker`), and logs
//! that name hooks and transactions by id, never a URL, header or secret.
//!
//! **Security and concurrency (human review):** SSRF at send time, the
//! opened secrets, the cursor lock and the message lease.

mod deliver;
mod enqueue;
mod evaluate;
mod profiles;
mod request;
mod rows;
mod transport;
mod wiring;

pub(crate) use self::transport::pinned_client;
pub(crate) use self::wiring::{WebhookWiring, workers};

#[cfg(test)]
mod tests;
