//! What the `hook.*` commands answer: a [`Hook`] (never its secret), the
//! created hook with its secret once ([`HookWithSecret`]), and an allowed
//! network ([`NetworkAllowed`]). Custom headers are opened with the
//! instance's keys to be answered; their values never print in `Debug`.

use std::fmt;

use liberty_core::{ProjectId, WebhookId};
use liberty_store::{StoreError, WebhookRow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroizing;

use super::{Header, Rule};
use crate::error::Result;
use crate::secrets::KeyProvider;
use crate::webhook::opened_headers;

/// A webhook. Its secret is never answered after `hook.create`.
#[derive(Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the hook's independent settings flags, as its answer shows them"
)]
pub struct Hook {
    /// Its id.
    pub id: WebhookId,
    /// Its project.
    pub project: ProjectId,
    /// Its name.
    pub name: String,
    /// What it is for.
    pub description: Option<String>,
    /// The dataset it listens to, or `*`.
    pub dataset: String,
    /// Where deliveries go.
    pub url: String,
    /// The delivery method.
    #[schemars(with = "crate::webhook::HttpMethod")]
    pub http_method: String,
    /// The API version of its filter and projection.
    pub api_version: String,
    /// Which changes fire it.
    pub rule: Rule,
    /// Whether drafts fire it.
    pub include_drafts: bool,
    /// Whether release versions fire it.
    pub include_all_versions: bool,
    /// Headers added to every delivery, with their names as sent.
    pub headers: Vec<Header>,
    /// Whether deliveries are signed (its secret is never answered again).
    pub has_secret: bool,
    /// Whether it is disabled.
    pub disabled: bool,
    /// Who created it.
    pub created_by: String,
    /// When it was created, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// When it was last changed, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub updated_at: String,
}

/// `hook.create`'s answer: the hook and, once, its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct HookWithSecret {
    /// The hook.
    #[serde(flatten)]
    pub hook: Hook,
    /// The signing secret as given; `null` for an unsigned hook.
    pub secret: Option<SecretText>,
}

/// A secret's text in the one answer that hands it back: serialized as the
/// text, never printed by `Debug`, wiped on drop.
#[derive(Clone, PartialEq, Eq, JsonSchema)]
#[schemars(transparent)]
pub struct SecretText(#[schemars(with = "String")] Zeroizing<String>);

/// `hook.allow_network`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct NetworkAllowed {
    /// The network, as stored.
    pub cidr: String,
    /// Whether it was new (`false`: it was allowed already).
    pub added: bool,
}

/// `hook.remove_network`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct NetworkRemoved {
    /// The network, as stored.
    pub cidr: String,
    /// Whether it was allowed (`false`: it was not in the allowlist).
    pub removed: bool,
}

impl SecretText {
    pub(super) fn new(secret: String) -> Self {
        Self(Zeroizing::new(secret))
    }

    /// The secret's text.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Serialize for SecretText {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        liberty_core::fmt_redacted("SecretText", f)
    }
}

/// Names only: values often carry tokens.
impl fmt::Debug for super::Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Header")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Never the URL (it may carry credentials) or the secret.
impl fmt::Debug for super::Create {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Create");
        out.field("project", &self.project).field("id", &self.id);
        liberty_wire::manage::hooks::fmt_hook_debug_fields(
            &mut out,
            &self.name,
            &self.dataset,
            &self.rule,
            &self.headers,
            &liberty_core::redacted_option(self.secret.as_ref()),
        );
        out.finish_non_exhaustive()
    }
}

/// Never the URL or the secret.
impl fmt::Debug for super::Update {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Update");
        out.field("project", &self.project)
            .field("hook", &self.hook);
        liberty_wire::manage::hooks::fmt_hook_debug_fields(
            &mut out,
            &self.name,
            &self.dataset,
            &self.rule,
            &self.headers,
            &liberty_core::redacted_patch(self.secret.as_ref()),
        );
        out.finish_non_exhaustive()
    }
}

/// Names only: values often carry tokens.
/// Never the URL: it may carry credentials.
impl fmt::Debug for Hook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hook")
            .field("id", &self.id)
            .field("project", &self.project)
            .field("name", &self.name)
            .field("dataset", &self.dataset)
            .field("rule", &self.rule)
            .field("headers", &self.headers)
            .field("has_secret", &self.has_secret)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl Hook {
    /// The answer for `row`, its headers opened with `keys` (asked for only
    /// when it has headers).
    pub(super) fn of<'k>(
        row: WebhookRow,
        keys: impl FnOnce() -> Result<&'k dyn KeyProvider>,
    ) -> Result<Self> {
        let headers = match opened_headers(&row, keys)? {
            Some(block) => block
                .entries()
                .0
                .into_iter()
                .map(|(name, value)| Header { name, value })
                .collect(),
            None => Vec::new(),
        };
        let rule = stored_rule(&row)?;
        let settings = row.settings;
        Ok(Self {
            id: row.id,
            project: row.project,
            name: settings.name,
            description: settings.description,
            dataset: settings.dataset.to_string(),
            url: settings.url,
            http_method: settings.http_method,
            api_version: settings.api_version.to_string(),
            rule,
            include_drafts: settings.include_drafts,
            include_all_versions: settings.include_all_versions,
            headers,
            has_secret: row.has_secret,
            disabled: settings.is_disabled,
            created_by: row.created_by,
            created_at: row.created_at.event_text(),
            updated_at: row.updated_at.event_text(),
        })
    }
}

/// The rule `row` was stored with.
pub(super) fn stored_rule(row: &WebhookRow) -> Result<Rule> {
    Rule::deserialize(&row.settings.rule).map_err(|error| {
        StoreError::InvalidStoredValue {
            column: "webhooks.rule",
            value: row.id.to_string(),
            reason: error.to_string(),
        }
        .into()
    })
}
