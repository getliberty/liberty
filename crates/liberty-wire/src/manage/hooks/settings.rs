//! [`HookSettings`]: a hook's delivery settings, as a create body sends
//! them. Parsing checks only shape; `liberty_manage::webhook::
//! WebhookConfig` is built from them and refuses bad values with typed
//! errors. The secret and header values never show in `Debug`.

use std::fmt;

use liberty_core::{ApiVersion, DatasetSelector};
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A hook's delivery settings, as `POST /hooks/projects/<p>` sends them
/// ([`super::CreateHookRequest`] adds `type`, `name`, `description` and
/// `isDisabledByUser`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSettings {
    /// A dataset name, or `*` for all.
    pub dataset: DatasetSelector,
    /// The delivery URL, as sent.
    pub url: String,
    /// `POST` (the default), `PUT`, `PATCH`, `DELETE` or `GET`, as sent.
    #[serde(default)]
    pub http_method: Option<String>,
    /// The API version of the filter and projection.
    pub api_version: ApiVersion,
    /// Which changes fire it.
    pub rule: HookRule,
    /// `includeDrafts`.
    #[serde(default)]
    pub include_drafts: bool,
    /// `includeAllVersions`.
    #[serde(default)]
    pub include_all_versions: bool,
    /// Custom headers, every entry as sent.
    #[serde(default)]
    pub headers: HookHeaders,
    /// The signing secret.
    #[serde(default)]
    pub secret: Option<String>,
}

/// `rule`: `{on, filter?, projection?}`; answered with `null` for an
/// absent filter or projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRule {
    /// `create`, `update` and/or `delete`, as sent.
    pub on: Vec<String>,
    /// A GROQ filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// A GROQ projection.
    #[serde(default)]
    pub projection: Option<String>,
}

/// `headers`: a JSON object read entry by entry, so a name sent twice is
/// kept twice (a map would silently keep the last).
#[derive(Default, Clone, PartialEq, Eq)]
pub struct HookHeaders(pub Vec<(String, String)>);

impl fmt::Debug for HookSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookSettings")
            .field("dataset", &self.dataset)
            .field("http_method", &self.http_method)
            .field("api_version", &self.api_version)
            .field("rule", &self.rule)
            .field("include_drafts", &self.include_drafts)
            .field("include_all_versions", &self.include_all_versions)
            .field("headers", &self.headers)
            .field(
                "secret",
                &liberty_core::redacted_option(self.secret.as_ref()),
            )
            .finish_non_exhaustive()
    }
}

/// Names only: values often carry tokens.
impl fmt::Debug for HookHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

/// Appends the non-secret hook fields (`name`, `dataset`, `rule`, `headers`,
/// redacted `secret`) shared across webhook wire and command `Debug` impls to
/// `out`, omitting the URL (which may carry credentials).
pub fn fmt_hook_debug_fields(
    out: &mut fmt::DebugStruct<'_, '_>,
    name: &dyn fmt::Debug,
    dataset: &dyn fmt::Debug,
    rule: &dyn fmt::Debug,
    headers: &dyn fmt::Debug,
    secret: &dyn fmt::Debug,
) {
    out.field("name", name)
        .field("dataset", dataset)
        .field("rule", rule)
        .field("headers", headers)
        .field("secret", secret);
}

/// An object of the entries in order (a hook's answer shows them to its
/// readers).
impl Serialize for HookHeaders {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for HookHeaders {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(EntriesVisitor)
    }
}

struct EntriesVisitor;

impl<'de> Visitor<'de> for EntriesVisitor {
    type Value = HookHeaders;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of header names to string values")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry()? {
            entries.push(entry);
        }
        Ok(HookHeaders(entries))
    }
}
