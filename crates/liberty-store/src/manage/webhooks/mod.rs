//! Webhooks of the scope's projects (task MW4): the live hooks of a
//! project, one hook, creating, changing and deleting one (`writes`), and
//! the instance's network allowlist (`networks`), and its delivery log
//! (`logs`). A hook is reached only through its project, and that project
//! only through the scope. The delivery worker's own, instance-wide
//! statements are `delivery`; the registry of the keys that seal hook
//! values, and the re-wrap job's batch, are `keys`.
//!
//! The signing secret and the custom headers arrive sealed (envelope
//! encryption, `liberty_manage::secrets`) and are stored as given. No
//! statement reads a secret back: a row says only whether it has one. A
//! deleted hook keeps its row (`deleted_at`, the API's `deletedAt`) but
//! loses both sealed columns in the statement that deletes it.
//!
//! **Lock order: the project row (`FOR KEY SHARE`), then the hook.**
//! Human review: secrets.

pub(crate) mod delivery;
mod keys;
mod logs;
mod networks;
mod reads;
mod row;
mod writes;

pub use delivery::{
    AttemptRecord, ClaimedMessage, CursorLock, DeliveryHook, FailureReason, MessageStatus,
    NewMessage, NextState, WebhookOutbox,
};
pub use keys::{
    KeyRecord, KeyRegistration, KeyRetirement, KeyRotation, KeyState, RewrapKeys, SealedRow,
};
pub use logs::{AttemptFilter, LogPage, StoredAttempt, StoredMessage};
pub use row::{StoredSettings, WebhookRow};
pub use writes::{SealedChange, WebhookSettings};

use row::HookRecord;
