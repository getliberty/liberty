//! What every hook write shares: the settings checked by the one webhook
//! model ([`Proposed::check`]), the URL checked against the instance's
//! network policy ([`reachable`]), the secret and headers sealed for their
//! row ([`seal_secret`], [`seal_headers`]) and the audit fields.

use liberty_core::{ApiVersion, DatasetSelector, ManagementLimits, WebhookId};
use liberty_store::{ManageCatalog, SealedChange, WebhookRow, WebhookSettings};
use liberty_wire::manage::hooks::{HookHeaders, HookRule, HookSettings};
use serde_json::json;

use super::{Header, Rule};
use crate::audit::Fields;
use crate::error::{Result, ValidationError};
use crate::secrets::Sealed;
use crate::service::{Call, ManageTx};
use crate::webhook::{
    ConfigError, HeaderBlock, HttpMethod, NetworkPolicy, SealedColumn, TargetUrl, WebhookConfig,
    WebhookSecret, aad, check_reach, stored_policy,
};

/// A hook's settings, every one present: `hook.create`'s input, or
/// `hook.update`'s merged onto the stored hook.
pub(super) struct Proposed<'a> {
    pub(super) name: &'a str,
    pub(super) description: Option<&'a str>,
    pub(super) dataset: &'a str,
    pub(super) url: &'a str,
    pub(super) http_method: Option<&'a str>,
    pub(super) api_version: &'a str,
    pub(super) rule: &'a Rule,
    pub(super) include_drafts: bool,
    pub(super) include_all_versions: bool,
    pub(super) disabled: bool,
}

/// Settings the webhook model accepted.
pub(super) struct Checked {
    name: String,
    /// The URL as sent, which is stored and answered; `url` is it parsed.
    sent_url: String,
    description: Option<String>,
    pub(super) dataset: DatasetSelector,
    pub(super) url: TargetUrl,
    http_method: HttpMethod,
    api_version: ApiVersion,
    rule: serde_json::Value,
    include_drafts: bool,
    include_all_versions: bool,
    pub(super) disabled: bool,
}

/// Why `field` is refused; never echoes the value.
fn refused(field: &'static str, reason: &dyn std::fmt::Display) -> ValidationError {
    ValidationError::Field {
        field,
        reason: reason.to_string(),
    }
}

impl Proposed<'_> {
    /// The settings checked, with the `headers` and `secret` being written
    /// (none when they are kept as stored).
    pub(super) fn check(
        &self,
        headers: &HookHeaders,
        secret: Option<&str>,
    ) -> std::result::Result<Checked, ValidationError> {
        let name = checked_name(self.name)?;
        let max = ManagementLimits::MAX_WEBHOOK_DESCRIPTION_CHARS;
        if self
            .description
            .is_some_and(|text| text.chars().count() > max)
        {
            return Err(refused(
                "description",
                &format!("must be at most {max} characters"),
            ));
        }
        let dataset = self.dataset.parse().map_err(|e| refused("dataset", &e))?;
        let api_version = self
            .api_version
            .parse()
            .map_err(|e| refused("api_version", &e))?;
        let config = WebhookConfig::try_from(HookSettings {
            dataset,
            url: self.url.to_owned(),
            http_method: self.http_method.map(str::to_owned),
            api_version,
            rule: HookRule {
                on: self.rule.on.clone(),
                filter: self.rule.filter.clone(),
                projection: self.rule.projection.clone(),
            },
            include_drafts: self.include_drafts,
            include_all_versions: self.include_all_versions,
            headers: headers.clone(),
            secret: secret.map(str::to_owned),
        })
        .map_err(|error| config_refused(&error))?;
        config.check_rule().map_err(|e| refused("rule", &e))?;
        Ok(Checked {
            name,
            sent_url: self.url.to_owned(),
            description: self.description.map(str::to_owned),
            dataset: config.dataset,
            url: config.url,
            http_method: config.http_method,
            api_version: config.api_version,
            rule: json!({
                "on": self.rule.on,
                "filter": self.rule.filter,
                "projection": self.rule.projection,
            }),
            include_drafts: self.include_drafts,
            include_all_versions: self.include_all_versions,
            disabled: self.disabled,
        })
    }
}

/// The name as stored: without surrounding spaces, not empty, within
/// [`ManagementLimits::MAX_WEBHOOK_NAME_CHARS`].
fn checked_name(name: &str) -> std::result::Result<String, ValidationError> {
    let name = name.trim();
    let max = ManagementLimits::MAX_WEBHOOK_NAME_CHARS;
    if name.is_empty() {
        Err(refused("name", &"must not be empty"))
    } else if name.chars().count() > max {
        Err(refused(
            "name",
            &format!("must be at most {max} characters"),
        ))
    } else {
        Ok(name.to_owned())
    }
}

/// A refusal of the webhook model, by the input field it is about.
fn config_refused(error: &ConfigError) -> ValidationError {
    let field = match error {
        ConfigError::Url(_) => "url",
        ConfigError::Method(_) => "http_method",
        ConfigError::Operation(_) | ConfigError::NoOperations => "rule",
        ConfigError::Headers(_) => "headers",
        ConfigError::Secret(_) => "secret",
    };
    refused(field, error)
}

/// The input's headers as the wire spells them.
pub(super) fn sent(headers: &[Header]) -> HookHeaders {
    HookHeaders(
        headers
            .iter()
            .map(|header| (header.name.clone(), header.value.clone()))
            .collect(),
    )
}

/// Refuses `url` unless every address its host resolves to is public or
/// in a network the instance allows (Sanity's 400 "Hostname not allowed",
/// "Hostname not resolvable: <host>").
pub(super) async fn reachable(call: &Call<'_>, tx: &mut ManageTx, url: &TargetUrl) -> Result<()> {
    let policy = network_policy(tx).await?;
    check_reach(url, &policy, call.resolver())
        .await
        .map_err(|unreachable| refused("url", &unreachable).into())
}

/// The instance's network policy: public addresses and the allowed
/// networks.
async fn network_policy(tx: &mut ManageTx) -> Result<NetworkPolicy> {
    let networks = ManageCatalog::webhook_networks(tx.conn()).await?;
    Ok(stored_policy(networks)?)
}

/// `secret` sealed for hook `id`.
pub(super) fn seal_secret(call: &Call<'_>, id: &WebhookId, secret: &str) -> Result<Vec<u8>> {
    let secret = WebhookSecret::new(secret.to_owned()).map_err(|e| refused("secret", &e))?;
    let sealed = Sealed::seal(call.keys()?, &secret, &aad(id, SealedColumn::Secret))?;
    Ok(sealed.to_bytes())
}

/// `headers` sealed for hook `id`; `None` for none.
pub(super) fn seal_headers(
    call: &Call<'_>,
    id: &WebhookId,
    headers: &HookHeaders,
) -> Result<Option<Vec<u8>>> {
    let block = HeaderBlock::new(headers).map_err(|e| refused("headers", &e))?;
    if block.is_empty() {
        return Ok(None);
    }
    let sealed = Sealed::seal(call.keys()?, &block, &aad(id, SealedColumn::Headers))?;
    Ok(Some(sealed.to_bytes()))
}

impl Checked {
    /// The store's settings, with the sealed columns as given.
    pub(super) fn stored<'a>(
        &'a self,
        headers: SealedChange<'a>,
        secret: SealedChange<'a>,
    ) -> WebhookSettings<'a> {
        WebhookSettings {
            name: &self.name,
            description: self.description.as_deref(),
            dataset: &self.dataset,
            url: &self.sent_url,
            http_method: self.http_method.as_str(),
            api_version: self.api_version,
            rule: &self.rule,
            include_drafts: self.include_drafts,
            include_all_versions: self.include_all_versions,
            is_disabled: self.disabled,
            headers,
            secret,
        }
    }
}

/// The audit fields of hook `id` with `checked` settings: ids and flags,
/// never its URL, name, headers or secret.
pub(super) fn described(id: &WebhookId, checked: &Checked, has_secret: bool) -> Fields {
    Fields::new()
        .with("id", id)
        .with("dataset", &checked.dataset)
        .with("disabled", &checked.disabled)
        .with("hasSecret", &has_secret)
}

/// The audit fields of `row` as stored.
pub(super) fn stored_fields(row: &WebhookRow) -> Fields {
    Fields::new()
        .with("id", &row.id)
        .with("dataset", &row.settings.dataset)
        .with("disabled", &row.settings.is_disabled)
        .with("hasSecret", &row.has_secret)
}
