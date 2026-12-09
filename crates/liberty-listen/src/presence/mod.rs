//! Studio live presence fan-out (`/{version}/socket/{dataset}`):
//!
//! - **Zero-copy local fan-out:** each [`PresenceEvent`](liberty_wire::presence::PresenceEvent)
//!   is serialized once into an `Arc<str>` and fanned out to every local
//!   subscriber on `(project_id, dataset_name)` without re-serializing.
//! - **Bounded queues & backpressure:** each subscriber holds a bounded
//!   `mpsc::channel(limits.subscriber_queue)`; a lagged subscriber is evicted
//!   and signalled immediately via [`PresenceRecv::Lagged`].
//! - **RAII session cleanup:** [`PresenceSession`] tracks every subscription
//!   and announced session id of a socket; on close or drop it unsubscribes
//!   and broadcasts `disconnect` for every active session.
//! - **Horizontal scaling:** [`PresenceTransport`] abstracts cross-node
//!   delivery ([`LocalPresenceTransport`] for tests/single-node,
//!   [`PgNotifyPresenceTransport`] using one shared Postgres `LISTEN`/`NOTIFY`
//!   connection per node with own-echo suppression). Human review: concurrency.

mod error;
mod hub;
mod outbound;
mod session;
mod subscription;
mod transport;

pub use error::PresenceError;
pub use hub::{PresenceHub, PresenceStats};
pub use session::PresenceSession;
pub use subscription::{PresenceRecv, PresenceSubscription};
pub use transport::{
    InboundDeliver, LocalPresenceTransport, PgNotifyPresenceTransport, PresenceTransport,
    PublishFuture,
};
