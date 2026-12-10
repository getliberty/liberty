//! The webhook model: what a hook is, which changes it fires on, the
//! request it sends, where it may send it and what follows an attempt.
//! No network I/O but host resolution (`reach`): the delivery worker
//! (`liberty-server`, decision `2026-12-17-webhook-delivery`) connects,
//! sends and stores messages.
//!
//! - `config`: [`WebhookConfig`], a hook's delivery settings built from
//!   the webhooks API's body (`liberty-wire`) with a typed
//!   [`ConfigError`], and [`HttpMethod`].
//! - `target_url`: [`TargetUrl`], whose `Debug` hides credentials.
//! - `headers`: [`CustomHeaders`] (names `[A-Za-z0-9-]`, none reserved or
//!   repeated, at most 2 kB); values never show in `Debug`.
//! - `secret`: [`WebhookSecret`] and the MS1 sealing seam.
//! - `rule`: [`Rule`], a hook's operations, filter and projection compiled
//!   once with `liberty-groq`, and the [`Verdict`] on one [`Change`].
//! - `delivery`: one delivery: [`Delivery`] (headers and body, MGMT-R
//!   §5.2), [`Signer`] (the `sanity-webhook-signature` header
//!   `@sanity/webhook` verifies, MGMT-R §5.1), [`HookProfile`] and
//!   [`Outcome`].
//! - `network`: [`NetworkPolicy`], the SSRF guard over resolved addresses,
//!   and the [`NON_PUBLIC`] range table.
//! - `reach`: [`check_reach`], the guard applied when a hook's URL is
//!   stored, through the [`HostResolver`] port ([`SystemResolver`]).
//! - `header_block`: [`HeaderBlock`], the custom headers as sealed.
//! - `stored`: a hook read back from the store: the sealed columns' AAD,
//!   the opened headers, the allowlist as a policy ([`stored_policy`]).
//!
//! **Security (human review):** the signature, the network policy, the
//! reach check and the secrets.

mod config;
mod delivery;
mod header_block;
mod headers;
mod network;
mod reach;
mod rule;
mod secret;
mod stored;
mod target_url;

pub use config::{ConfigError, HttpMethod, WebhookConfig};
pub use delivery::{
    Delivery, DeliveryError, DeliveryRequest, HookProfile, Outcome, ProfileError, Response,
    RetryPolicy, SIGNATURE_HEADER, Signer, TransportFailure, serialized,
};
pub use header_block::HeaderBlock;
pub(crate) use headers::NAME_PATTERN as HEADER_NAME_PATTERN;
pub use headers::{CustomHeaders, HeaderError};
pub use network::{AddressClass, NON_PUBLIC, NetworkError, NetworkPolicy, Reach};
pub use reach::{
    HostResolver, LookupFailure, RESOLVE_TIMEOUT, SystemResolver, Unreachable, allowed_addresses,
    check_reach,
};
pub use rule::{Change, Operation, Rule, RuleError, RuleSpec, Skip, Verdict};
pub use secret::{SecretError, WebhookSecret};
pub use stored::{OpenError, stored_policy};
pub(crate) use stored::{SealedColumn, aad, opened_headers};
pub use target_url::{TargetUrl, TargetUrlError};
