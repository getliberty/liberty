//! The webhook model: configuration, rule, signature, delivery headers and
//! the network policy (`liberty_manage::webhook`, task MH1).

mod config;
mod delivery;
mod network;
mod rule;

use std::sync::LazyLock;

use liberty_core::{DocumentId, Limits, ProjectId};
use liberty_groq::{DateTime, QueryCache, Value};
use liberty_manage::webhook::{ConfigError, Rule, RuleError, WebhookConfig};
use liberty_wire::manage::hooks::HookSettings;
use serde_json::{Value as Json, json};

/// The settings `body` sends, as the HTTP front end builds them.
pub(super) fn try_config(body: Json) -> Result<WebhookConfig, ConfigError> {
    let settings: HookSettings = serde_json::from_value(body).unwrap_or_else(|e| panic!("{e}"));
    WebhookConfig::try_from(settings)
}

pub(super) fn config(body: Json) -> WebhookConfig {
    try_config(body).unwrap_or_else(|e| panic!("{e}"))
}

pub(super) fn base(rule: Json) -> Json {
    let mut body = json!({"dataset": "production", "url": "https://hooks.example.com/in", "apiVersion": "v2021-03-25"});
    body["rule"] = rule;
    body
}

/// The compiled queries of this test process, as a server's.
static QUERIES: LazyLock<QueryCache> =
    LazyLock::new(|| QueryCache::new(Limits::DEFAULT.query_cache));

/// This test process's compiled queries.
pub(crate) fn queries() -> &'static QueryCache {
    &QUERIES
}

pub(super) fn project(text: &str) -> ProjectId {
    text.parse().unwrap_or_else(|e| panic!("{e}"))
}

/// `config`'s rule, compiled as the delivery worker compiles it, for `p1`.
pub(super) fn compiled(config: &WebhookConfig) -> Result<Rule, RuleError> {
    config.rule(queries(), &project("p1"), Limits::DEFAULT.query)
}

pub(super) fn rule(rule: Json) -> Rule {
    compiled(&config(base(rule))).unwrap_or_else(|e| panic!("{e}"))
}

pub(super) fn id(text: &str) -> DocumentId {
    text.parse().unwrap_or_else(|e| panic!("{e}"))
}

pub(super) fn doc(json: Json) -> Value {
    Value::from(json)
}

pub(super) fn millis(ms: i64) -> DateTime {
    DateTime::from_millis(ms).unwrap_or_else(|| panic!("{ms}"))
}
