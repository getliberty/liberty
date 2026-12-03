//! A hook as the CLI reads it (`GroqHook` in `CLI/actions/hook/types.ts`,
//! completed by `D:hooks-api`), and the answer to its delete.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::{HookHeaders, HookKind, HookRule};

/// One hook of `GET /hooks/projects/<p>`, and the answer of its create,
/// read and edit.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors the CLI's GroqHook flags one to one"
)]
pub struct HookAnswer {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// Always `"document"`.
    #[serde(rename = "type")]
    pub kind: HookKind,
    /// Its name.
    pub name: String,
    /// Free text, or `null`.
    pub description: Option<String>,
    /// A dataset name, or `*` for all.
    pub dataset: String,
    /// Where it delivers.
    pub url: String,
    /// The delivery method.
    pub http_method: String,
    /// The API version of its filter and projection.
    pub api_version: String,
    /// Which changes fire it.
    pub rule: HookRule,
    /// `includeDrafts`.
    pub include_drafts: bool,
    /// `includeAllVersions`.
    pub include_all_versions: bool,
    /// Its custom headers, values included (its readers manage it).
    pub headers: HookHeaders,
    /// The signing secret: only in the answer of its create; `null` after
    /// (Liberty stores it sealed and never shows it again).
    pub secret: Option<String>,
    /// Whether it does not fire.
    pub is_disabled: bool,
    /// Whether its owner disabled it.
    pub is_disabled_by_user: bool,
    /// When it was created, RFC 3339 in UTC.
    pub created_at: String,
    /// Who created it.
    pub created_by_user_id: String,
    /// A listed hook is live, so always `null`.
    pub deleted_at: Option<String>,
}

/// The `200` body of `DELETE /hooks/projects/<p>/<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedHook {
    /// The deleted hook's id.
    pub id: String,
    /// Always `true`.
    pub deleted: bool,
}

/// Without the URL (it may carry credentials), header values and secret.
impl fmt::Debug for HookAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("HookAnswer");
        out.field("id", &self.id)
            .field("project_id", &self.project_id);
        super::fmt_hook_debug_fields(
            &mut out,
            &self.name,
            &self.dataset,
            &self.rule,
            &self.headers,
            &liberty_core::redacted_option(self.secret.as_ref()),
        );
        out.field("is_disabled", &self.is_disabled)
            .finish_non_exhaustive()
    }
}
