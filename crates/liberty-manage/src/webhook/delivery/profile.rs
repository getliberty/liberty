//! A stored hook made ready to deliver ([`HookProfile`]): its settings
//! opened and checked by the one webhook model ([`WebhookConfig`], as a
//! write checks them), its rule compiled through the process's compiled
//! queries (kept for the hook's project) and its signer keyed once.
//! The delivery worker keeps a profile while the hook's row is unchanged
//! ([`HookProfile::version`]).
//!
//! **Security (human review):** opens the sealed secret and headers.

use liberty_core::{ProjectId, QueryLimits, Timestamp, WebhookId};
use liberty_groq::QueryCache;
use liberty_store::{DeliveryHook, StoreError, WebhookRow};
use liberty_wire::manage::hooks::{HookHeaders, HookRule, HookSettings};

use super::super::config::{ConfigError, WebhookConfig};
use super::super::rule::{Rule, RuleError};
use super::super::secret::WebhookSecret;
use super::super::stored::{OpenError, SealedColumn, aad, opened_headers};
use super::signature::Signer;
use crate::secrets::{KeyProvider, Sealed};

/// A hook ready to deliver.
#[derive(Debug)]
pub struct HookProfile {
    /// The hook.
    pub id: WebhookId,
    /// Its project.
    pub project: ProjectId,
    /// When it was created: it fires for transactions committed since.
    pub created_at: Timestamp,
    /// When its row last changed: a newer row needs a new profile.
    pub version: Timestamp,
    /// Whether its owner disabled it.
    pub disabled: bool,
    /// Its settings: URL, method, custom headers, variants.
    pub config: WebhookConfig,
    /// Its operations, filter and projection, compiled.
    pub rule: Rule,
    /// Its signer, when it has a secret.
    pub signer: Option<Signer>,
}

/// Why a stored hook cannot be delivered for.
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    /// A sealed column did not open.
    #[error("webhook {hook}: {source}")]
    Open {
        /// The hook.
        hook: WebhookId,
        /// Why.
        #[source]
        source: OpenError,
    },
    /// Its stored settings no longer pass the webhook model (a bug, or a
    /// row written around the commands).
    #[error("webhook {hook}: stored settings: {source}")]
    Config {
        /// The hook.
        hook: WebhookId,
        /// Why.
        #[source]
        source: ConfigError,
    },
    /// Its filter or projection no longer compiles.
    #[error("webhook {hook}: {source}")]
    Rule {
        /// The hook.
        hook: WebhookId,
        /// Why.
        #[source]
        source: RuleError,
    },
    /// Its stored rule is not `{on, filter, projection}`.
    #[error(transparent)]
    Stored(#[from] StoreError),
}

impl HookProfile {
    /// `hook` opened with `keys` (needed only when it has a secret or
    /// custom headers) and checked, its rule compiled under `limits`
    /// through `queries` for its project. O(settings + rule compile),
    /// `O(rule text)` when the rule's texts are kept.
    pub fn open(
        hook: &DeliveryHook,
        keys: Option<&dyn KeyProvider>,
        (queries, limits): (&QueryCache, QueryLimits),
    ) -> Result<Self, ProfileError> {
        let row = &hook.row;
        let id = || row.id.clone();
        let provider = || keys.ok_or(OpenError::KeysUnavailable);
        let opened = |source| ProfileError::Open { hook: id(), source };
        let block = opened_headers(row, provider).map_err(opened)?;
        let mut config = unsealed_config(row)?;
        if let Some(block) = &block {
            config.headers = block.headers().map_err(|error| ProfileError::Config {
                hook: id(),
                source: error.into(),
            })?;
        }
        if let Some(bytes) = &hook.secret_sealed {
            let keys = provider().map_err(opened)?;
            let aad = aad(&row.id, SealedColumn::Secret);
            let secret = Sealed::<WebhookSecret>::from_bytes(bytes)
                .and_then(|sealed| sealed.open(keys, &aad))
                .map_err(|error| opened(OpenError::Seal(error)))?;
            config.secret = Some(secret);
        }
        let compiled = config
            .rule(queries, &row.project, limits)
            .map_err(|source| ProfileError::Rule { hook: id(), source })?;
        Ok(Self {
            id: id(),
            project: row.project.clone(),
            created_at: row.created_at,
            version: row.updated_at,
            disabled: row.settings.is_disabled,
            signer: config.signer(),
            rule: compiled,
            config,
        })
    }
}

/// `row`'s settings checked by the webhook model, without its sealed
/// headers and secret (set from their zeroizing buffers by the caller).
fn unsealed_config(row: &WebhookRow) -> Result<WebhookConfig, ProfileError> {
    let rule: HookRule = serde_json::from_value(row.settings.rule.clone()).map_err(|error| {
        StoreError::InvalidStoredValue {
            column: "webhooks.rule",
            value: row.id.to_string(),
            reason: error.to_string(),
        }
    })?;
    let settings = &row.settings;
    WebhookConfig::try_from(HookSettings {
        dataset: settings.dataset.clone(),
        url: settings.url.clone(),
        http_method: Some(settings.http_method.clone()),
        api_version: settings.api_version,
        rule,
        include_drafts: settings.include_drafts,
        include_all_versions: settings.include_all_versions,
        headers: HookHeaders::default(),
        secret: None,
    })
    .map_err(|source| ProfileError::Config {
        hook: row.id.clone(),
        source,
    })
}
