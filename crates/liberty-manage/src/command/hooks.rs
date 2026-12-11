//! Webhooks (`hook.*`; task MW4): the inputs here; the answers and reads
//! (`answer`, `read`, `logs`), the checks every write shares (`settings`), and
//! each change in one file (`create`, `update`, `delete`), the instance's
//! network allowlist (`networks`), and the HTTP bodies as inputs (`wire`).
//!
//! A hook's settings are checked by the one webhook model
//! ([`crate::webhook::WebhookConfig`]: URL, method, operations, filter and
//! projection compiled as GROQ, custom headers, secret) before any store
//! call; its URL's host must resolve to public addresses or a network the
//! instance allows (`webhook::check_reach`, Sanity's 400 "Hostname not
//! allowed"). The signing secret and custom headers are sealed with the
//! instance's key file before they are stored; the secret is answered
//! once, by `hook.create`, and never again. Audit rows hold the hook's id,
//! dataset and flags: never its URL (it may carry credentials), name,
//! headers or secret.
//!
//! The delivery log (`logs`: `hook.messages`, `hook.attempts`; `hook.attempt`
//! is not found for document hooks, as on the reference) reads what the delivery worker (`liberty-server`,
//! decision 2026-12-17-webhook-delivery) records. Human review: secrets,
//! the SSRF guard.

mod answer;
mod create;
mod delete;
mod logs;
mod networks;
mod read;
mod settings;
mod update;
mod wire;

use liberty_core::{ApiVersion, DatasetSelector, ManagementLimits, ProjectId, WebhookId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use answer::{Hook, HookWithSecret, NetworkAllowed, NetworkRemoved, SecretText};

use crate::webhook::{HEADER_NAME_PATTERN, TargetUrl};
pub use logs::{Attempt, AttemptState, Attempts, DeliveryAttempt, Message, Messages};

/// `hook.list`: the live webhooks of a project, oldest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
}

/// `hook.get`: one webhook.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {
    /// The project.
    pub project: ProjectId,
    /// The webhook.
    pub hook: WebhookId,
}

/// Which changes fire a hook: `{on, filter?, projection?}`. Stored with
/// `null` for an absent filter or projection; answered without it, so the
/// input and the answer share one schema (the console contract holds one
/// `HookRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// `create`, `update` and/or `delete`; at least one.
    #[schemars(with = "Vec<crate::webhook::Operation>", length(min = 1))]
    pub on: Vec<String>,
    /// A GROQ filter; every document when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// A GROQ projection; the whole document when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
}

/// A custom header sent with every delivery.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Header {
    /// Its name: letters, digits and `-`.
    #[schemars(pattern(HEADER_NAME_PATTERN))]
    pub name: String,
    /// Its value. Stored sealed; never audited.
    pub value: String,
}

/// `hook.create`: a new webhook. Its secret and headers are sealed with
/// the instance's key file; the secret is answered once.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The project.
    pub project: ProjectId,
    /// Its name: unique among the project's webhooks, ignoring case.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_WEBHOOK_NAME_CHARS))]
    pub name: String,
    /// What it is for.
    #[serde(default)]
    #[schemars(length(max = ManagementLimits::MAX_WEBHOOK_DESCRIPTION_CHARS))]
    pub description: Option<String>,
    /// A dataset name, or `*` for every dataset of the project.
    #[schemars(with = "DatasetSelector")]
    pub dataset: String,
    /// Where deliveries go: an `http` or `https` URL whose host resolves
    /// to public addresses (or a network the instance allows).
    #[schemars(with = "TargetUrl")]
    pub url: String,
    /// `POST` (the default), `PUT`, `PATCH`, `DELETE` or `GET`.
    #[serde(default)]
    #[schemars(with = "Option<crate::webhook::HttpMethod>")]
    pub http_method: Option<String>,
    /// The API version its filter and projection are read in
    /// (`vYYYY-MM-DD`, `v1` or `vX`).
    #[schemars(with = "ApiVersion")]
    pub api_version: String,
    /// Which changes fire it.
    pub rule: Rule,
    /// Whether drafts fire it.
    #[serde(default)]
    pub include_drafts: bool,
    /// Whether release versions fire it.
    #[serde(default)]
    pub include_all_versions: bool,
    /// Headers added to every delivery (at most 2 kB together).
    #[serde(default)]
    pub headers: Vec<Header>,
    /// The signing secret of the `sanity-webhook-signature` header;
    /// unsigned when absent.
    #[serde(default)]
    pub secret: Option<String>,
    /// Whether it starts disabled.
    #[serde(default)]
    pub disabled: bool,
    /// The new hook's id, drawn when the input is decoded, so the audit row
    /// and a dry run name it.
    #[serde(skip, default = "fresh_id")]
    id: WebhookId,
}

/// `hook.update`: change a webhook. Every field left out keeps its value.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Update {
    /// The project.
    pub project: ProjectId,
    /// The webhook.
    pub hook: WebhookId,
    /// Its new name.
    #[serde(default)]
    #[schemars(length(min = 1, max = ManagementLimits::MAX_WEBHOOK_NAME_CHARS))]
    pub name: Option<String>,
    /// Its new description; removed by `null`.
    #[serde(default, deserialize_with = "super::fields::present")]
    #[schemars(
        with = "Option<String>",
        length(max = ManagementLimits::MAX_WEBHOOK_DESCRIPTION_CHARS)
    )]
    pub description: Option<Option<String>>,
    /// Its new dataset, or `*`.
    #[serde(default)]
    #[schemars(with = "Option<DatasetSelector>")]
    pub dataset: Option<String>,
    /// Its new URL.
    #[serde(default)]
    #[schemars(with = "Option<TargetUrl>")]
    pub url: Option<String>,
    /// Its new method.
    #[serde(default)]
    #[schemars(with = "Option<crate::webhook::HttpMethod>")]
    pub http_method: Option<String>,
    /// Its new API version.
    #[serde(default)]
    #[schemars(with = "Option<ApiVersion>")]
    pub api_version: Option<String>,
    /// Its new rule, whole.
    #[serde(default)]
    pub rule: Option<Rule>,
    /// Whether drafts fire it.
    #[serde(default)]
    pub include_drafts: Option<bool>,
    /// Whether release versions fire it.
    #[serde(default)]
    pub include_all_versions: Option<bool>,
    /// Its new headers, replacing every old one.
    #[serde(default)]
    pub headers: Option<Vec<Header>>,
    /// Its new secret; `null` makes it unsigned.
    #[serde(default, deserialize_with = "super::fields::present")]
    #[schemars(with = "Option<String>")]
    pub secret: Option<Option<String>>,
    /// Whether it is disabled.
    #[serde(default)]
    pub disabled: Option<bool>,
}

/// `hook.delete`: delete a webhook; it stops firing.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The project.
    pub project: ProjectId,
    /// The webhook.
    pub hook: WebhookId,
}

/// `hook.allow_network`: let webhooks reach a network that is not public
/// (loopback, private, link-local, …). Instance administrators, on the
/// local CLI only.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllowNetwork {
    /// The network, in CIDR notation (`10.0.0.0/8`, `fd00::/8`); not `/0`.
    pub cidr: String,
}

/// `hook.remove_network`: webhooks may no longer reach a network allowed
/// before (a catch-all stored before `hook.allow_network` refused one
/// included). Instance administrators, on the local CLI only.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveNetwork {
    /// The network, in CIDR notation, as `hook.list_networks` answers it.
    pub cidr: String,
}

/// `hook.list_networks`: the networks webhooks may reach although they are
/// not public, in address order. Instance administrators, on the local CLI
/// only.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListNetworks {}

impl Create {
    /// The id the hook is created under.
    pub fn id(&self) -> &WebhookId {
        &self.id
    }
}

/// A fresh, opaque webhook id ([`super::access::ids::fresh_segment_id`]).
fn fresh_id() -> WebhookId {
    super::access::ids::fresh_segment_id(WebhookId::try_new)
}
