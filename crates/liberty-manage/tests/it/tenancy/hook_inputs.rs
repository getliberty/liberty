//! The inputs and store settings of the webhook tenancy cases: `hook.*`
//! inputs carry more than their target, so they are built here.

use liberty_core::DatasetSelector;
use liberty_manage::hooks;
use liberty_store::{SealedChange, WebhookSettings};

use super::world::Project;

/// `hook.create`'s input for `project` (only its target is read).
pub(super) fn hook_create(project: &Project) -> hooks::Create {
    serde_json::from_value(serde_json::json!({
        "project": project.id, "name": "n", "dataset": "*", "url": "https://hook.example.test",
        "api_version": "v1", "rule": {"on": ["create"]},
    }))
    .unwrap()
}

/// `hook.update`'s input for `project`'s first hook.
pub(super) fn hook_update(project: &Project) -> hooks::Update {
    serde_json::from_value(serde_json::json!({"project": project.id, "hook": project.hooks[0]}))
        .unwrap()
}

/// Settings a hook probe writes.
pub(super) fn hook_settings() -> WebhookSettings<'static> {
    static RULE: std::sync::LazyLock<serde_json::Value> =
        std::sync::LazyLock::new(|| serde_json::json!({"on": ["create"]}));
    WebhookSettings {
        name: "fresh",
        description: None,
        dataset: &DatasetSelector::All,
        url: "https://hook.example.test",
        http_method: "POST",
        api_version: liberty_core::ApiVersion::V1,
        rule: &RULE,
        include_drafts: false,
        include_all_versions: false,
        is_disabled: false,
        headers: SealedChange::Keep,
        secret: SealedChange::Keep,
    }
}
