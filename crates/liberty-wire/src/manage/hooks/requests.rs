//! The bodies that create and edit a hook. Neither ever shows its secret
//! or header values in `Debug`.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::{HookHeaders, HookRule, HookSettings};

/// A hook's `type`: Liberty serves document hooks only (Sanity's
/// transaction hooks are not offered), so any other value is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HookKind {
    /// Fires per changed document.
    #[default]
    Document,
}

/// The body of `POST /hooks/projects/<p>`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateHookRequest {
    /// `"document"`, the default.
    #[serde(rename = "type", default)]
    pub kind: HookKind,
    /// Its name, unique in the project ignoring case.
    pub name: String,
    /// Free text.
    #[serde(default)]
    pub description: Option<String>,
    /// Created disabled.
    #[serde(default)]
    pub is_disabled_by_user: bool,
    /// Where and what it delivers.
    #[serde(flatten)]
    pub settings: HookSettings,
}

/// The body of `PATCH /hooks/projects/<p>/<id>`: each field changes only
/// when present; a `null` description or secret removes it.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchHookRequest {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Absent keeps it, `null` removes it.
    #[serde(default, with = "::serde_with::rust::double_option")]
    pub description: Option<Option<String>>,
    /// A dataset name, or `*`, as sent.
    #[serde(default)]
    pub dataset: Option<String>,
    /// A new delivery URL.
    #[serde(default)]
    pub url: Option<String>,
    /// A new method.
    #[serde(default)]
    pub http_method: Option<String>,
    /// A new API version, as sent.
    #[serde(default)]
    pub api_version: Option<String>,
    /// A new rule; `on` is required in it.
    #[serde(default)]
    pub rule: Option<HookRule>,
    /// `includeDrafts`.
    #[serde(default)]
    pub include_drafts: Option<bool>,
    /// `includeAllVersions`.
    #[serde(default)]
    pub include_all_versions: Option<bool>,
    /// Replaces every custom header.
    #[serde(default)]
    pub headers: Option<HookHeaders>,
    /// Absent keeps it, `null` removes it.
    #[serde(default, with = "::serde_with::rust::double_option")]
    pub secret: Option<Option<String>>,
    /// Disables or enables it.
    #[serde(default)]
    pub is_disabled_by_user: Option<bool>,
}

impl fmt::Debug for CreateHookRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateHookRequest")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("is_disabled_by_user", &self.is_disabled_by_user)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for PatchHookRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("PatchHookRequest");
        super::fmt_hook_debug_fields(
            &mut out,
            &self.name,
            &self.dataset,
            &self.rule,
            &self.headers,
            &liberty_core::redacted_patch(self.secret.as_ref()),
        );
        out.field("is_disabled_by_user", &self.is_disabled_by_user)
            .finish_non_exhaustive()
    }
}
