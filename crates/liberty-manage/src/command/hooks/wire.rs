//! The webhooks API's bodies as `hook.create` and `hook.update` inputs:
//! the one mapping from what the HTTP front end receives
//! (`liberty_wire::manage::hooks`) to the commands. Values stay as sent;
//! the commands check them.

use liberty_core::{ProjectId, WebhookId};
use liberty_wire::manage::hooks::{
    CreateHookRequest, HookHeaders, HookKind, HookRule, PatchHookRequest,
};

use super::{Create, Header, Rule, Update, fresh_id};

impl Create {
    /// `request` as a create in `project`, under a fresh id.
    pub fn from_wire(project: ProjectId, request: CreateHookRequest) -> Self {
        let HookKind::Document = request.kind;
        let settings = request.settings;
        Self {
            project,
            name: request.name,
            description: request.description,
            dataset: settings.dataset.to_string(),
            url: settings.url,
            http_method: settings.http_method,
            api_version: settings.api_version.to_string(),
            rule: rule(settings.rule),
            include_drafts: settings.include_drafts,
            include_all_versions: settings.include_all_versions,
            headers: headers(settings.headers),
            secret: settings.secret,
            disabled: request.is_disabled_by_user,
            id: fresh_id(),
        }
    }
}

impl Update {
    /// `request` as an edit of `hook` in `project`.
    pub fn from_wire(project: ProjectId, hook: WebhookId, request: PatchHookRequest) -> Self {
        Self {
            project,
            hook,
            name: request.name,
            description: request.description,
            dataset: request.dataset,
            url: request.url,
            http_method: request.http_method,
            api_version: request.api_version,
            rule: request.rule.map(rule),
            include_drafts: request.include_drafts,
            include_all_versions: request.include_all_versions,
            headers: request.headers.map(headers),
            secret: request.secret,
            disabled: request.is_disabled_by_user,
        }
    }
}

fn rule(rule: HookRule) -> Rule {
    Rule {
        on: rule.on,
        filter: rule.filter,
        projection: rule.projection,
    }
}

fn headers(headers: HookHeaders) -> Vec<Header> {
    headers
        .0
        .into_iter()
        .map(|(name, value)| Header { name, value })
        .collect()
}
