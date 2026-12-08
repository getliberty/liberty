//! The webhook delivery worker's statements (decision
//! `2026-12-17-webhook-delivery`, migration 0117): instance-wide like the
//! dataset purge (`manage/purge`), never a tenant's request, reached only
//! through [`Store::webhook_outbox`].
//!
//! - `cursor`: which datasets have hooks, and each dataset's log cursor
//!   ([`CursorLock`]): messages are enqueued in the transaction that
//!   advances it.
//! - `outbox`: [`WebhookOutbox`], the handle the statements hang off.
//! - `hooks`: the hooks a dataset's changes are evaluated against
//!   ([`DeliveryHook`]: the only read of a sealed secret), and the
//!   operator's allowed networks, read again before every pass (DNS
//!   rebinding: the send-time check uses the current allowlist).
//! - `queue`: claiming queue heads under a lease, settling attempts,
//!   cancelling and pruning.
//! - `model`: [`MessageStatus`], [`FailureReason`], [`DeliveryHook`].
//!
//! The tenant-scoped reads of messages and attempts (`hooks logs`) are
//! `ManageCatalog`'s (`webhooks::logs`).
//!
//! **Human review:** concurrency (cursor and lease), secrets.

mod cursor;
mod hooks;
mod model;
mod outbox;
mod queue;

pub use cursor::{CursorLock, NewMessage};
pub use model::{DeliveryHook, FailureReason, MessageStatus};
pub use outbox::WebhookOutbox;
pub use queue::{AttemptRecord, ClaimedMessage, NextState};
