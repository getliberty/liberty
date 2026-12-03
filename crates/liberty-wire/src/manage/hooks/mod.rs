//! The webhooks API's bodies (MGMT-R §2.9, `D:hooks-api`, API
//! `v2025-08-04`, global host), as `sanity hooks list|delete|logs|attempt` read them
//! and the HTTP front end writes them.
//!
//! - `settings`: [`HookSettings`], a hook's delivery settings, and its
//!   [`HookRule`] and [`HookHeaders`].
//! - `requests`: the create ([`CreateHookRequest`]) and edit
//!   ([`PatchHookRequest`]) bodies.
//! - `answer`: [`HookAnswer`] (the CLI's `GroqHook`) and [`DeletedHook`].
//! - `logs`: the delivery log: [`HookMessage`], [`DeliveryAttempt`] and
//!   their [`LogQuery`].
//!
//! Unknown fields are accepted, as Sanity is assumed to (unverified:
//! settle with fixture `mgmt-hook-unknown-fields`).

mod answer;
mod logs;
mod requests;
mod settings;

pub use answer::{DeletedHook, HookAnswer};
pub use logs::{AttemptStateQuery, DeliveryAttempt, HookMessage, LogQuery};
pub use requests::{CreateHookRequest, HookKind, PatchHookRequest};
pub use settings::{HookHeaders, HookRule, HookSettings, fmt_hook_debug_fields};
