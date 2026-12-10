//! A webhook's delivery settings, built from the webhooks API's body
//! (`liberty_wire::manage::hooks::HookSettings`, MGMT-R §2.9) with a typed
//! [`ConfigError`] per refused value; [`WebhookConfig::check_rule`] compiles
//! the GROQ parts as [`WebhookConfig::rule`] does, so a hook that is stored
//! is a hook that runs.

use liberty_core::{ApiVersion, DatasetSelector, DocumentClasses, ProjectId, QueryLimits};
use liberty_groq::QueryCache;
use liberty_wire::manage::hooks::HookSettings;

use super::delivery::Signer;
use super::headers::{CustomHeaders, HeaderError};
use super::rule::{Operation, Rule, RuleError, RuleSpec};
use super::secret::{SecretError, WebhookSecret};
use super::target_url::{TargetUrl, TargetUrlError};

/// A webhook's delivery settings. The hook's name, description and state
/// belong to the `hook.*` command inputs (`command::hooks`).
#[derive(Debug)]
pub struct WebhookConfig {
    /// The dataset it listens to, or `*` for all.
    pub dataset: DatasetSelector,
    /// Where deliveries go.
    pub url: TargetUrl,
    /// The delivery method; `POST` when not sent.
    pub http_method: HttpMethod,
    /// The API version its filter and projection are read in.
    pub api_version: ApiVersion,
    /// Its operations (at least one), filter and projection.
    pub rule: RuleSpec,
    /// Which variants besides published documents fire it.
    pub variants: DocumentClasses,
    /// Headers added to every delivery.
    pub headers: CustomHeaders,
    /// The signing secret; without one, deliveries are unsigned.
    pub secret: Option<WebhookSecret>,
}

/// Why a hook's settings are refused.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The URL.
    #[error(transparent)]
    Url(#[from] TargetUrlError),
    /// An `httpMethod` outside [`HttpMethod::ALL`].
    #[error("webhook httpMethod {0:?} is not one of POST, PUT, PATCH, DELETE, GET")]
    Method(String),
    /// A `rule.on` entry other than `create`, `update` or `delete`.
    #[error("webhook rule.on entry {0:?} is not one of create, update, delete")]
    Operation(String),
    /// An empty `rule.on` (unverified: settle with fixture
    /// `mgmt-hook-empty-rule-on`).
    #[error("webhook rule.on must name at least one of create, update, delete")]
    NoOperations,
    /// A custom header.
    #[error(transparent)]
    Headers(#[from] HeaderError),
    /// The secret.
    #[error(transparent)]
    Secret(#[from] SecretError),
}

impl TryFrom<HookSettings> for WebhookConfig {
    type Error = ConfigError;

    fn try_from(sent: HookSettings) -> Result<Self, Self::Error> {
        let on = sent
            .rule
            .on
            .iter()
            .map(|op| Operation::from_name(op).ok_or_else(|| ConfigError::Operation(op.clone())))
            .collect::<Result<Vec<Operation>, _>>()?;
        if on.is_empty() {
            return Err(ConfigError::NoOperations);
        }
        let http_method = match &sent.http_method {
            Some(method) => {
                HttpMethod::from_name(method).ok_or_else(|| ConfigError::Method(method.clone()))?
            }
            None => HttpMethod::default(),
        };
        Ok(Self {
            url: TargetUrl::try_from(sent.url.as_str())?,
            headers: CustomHeaders::try_from(&sent.headers)?,
            secret: sent.secret.map(WebhookSecret::new).transpose()?,
            dataset: sent.dataset,
            http_method,
            api_version: sent.api_version,
            rule: RuleSpec {
                on,
                filter: sent.rule.filter,
                projection: sent.rule.projection,
            },
            variants: DocumentClasses {
                drafts: sent.include_drafts,
                versions: sent.include_all_versions,
            },
        })
    }
}

impl WebhookConfig {
    /// The rule compiled for delivery under `limits` through `queries`,
    /// kept for `project` (the hook's); fails on a filter or projection
    /// that is not valid GROQ in this hook's API version.
    pub fn rule(
        &self,
        queries: &QueryCache,
        project: &ProjectId,
        limits: QueryLimits,
    ) -> Result<Rule, RuleError> {
        Rule::compile(
            &self.rule,
            (self.api_version, self.variants),
            queries,
            project,
            limits,
        )
    }

    /// Whether the rule compiles ([`WebhookConfig::rule`]'s failure), with
    /// nothing kept: a write's check ([`Rule::check`]).
    pub fn check_rule(&self) -> Result<(), RuleError> {
        Rule::check(&self.rule, self.api_version)
    }

    /// The signer of its deliveries, when it has a secret.
    pub fn signer(&self) -> Option<Signer> {
        self.secret.as_ref().map(Signer::new)
    }
}

/// How a delivery is sent. [`HttpMethod::ALL`] is the set the store's
/// `webhooks.http_method` CHECK allows (test
/// `http_methods_match_the_store_check`).
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Hash,
    schemars::JsonSchema,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[schemars(rename_all = "UPPERCASE")]
#[strum(serialize_all = "UPPERCASE")]
pub enum HttpMethod {
    /// `POST`, the default.
    #[default]
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `GET`.
    Get,
}

impl HttpMethod {
    /// Every method, in the order of the store's CHECK.
    pub const ALL: [Self; 5] = [Self::Post, Self::Put, Self::Patch, Self::Delete, Self::Get];

    /// The method's name, as the wire and the store spell it.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// The method spelled `name`, if any.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }
}

impl From<HttpMethod> for http::Method {
    fn from(method: HttpMethod) -> Self {
        match method {
            HttpMethod::Post => Self::POST,
            HttpMethod::Put => Self::PUT,
            HttpMethod::Patch => Self::PATCH,
            HttpMethod::Delete => Self::DELETE,
            HttpMethod::Get => Self::GET,
        }
    }
}
