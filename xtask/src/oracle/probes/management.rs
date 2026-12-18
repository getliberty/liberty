//! The control plane: dataset create and delete with embeddings and the
//! embeddings settings (client-unit `datasets`, H1), a project `POST` without
//! a method override (client-unit `PROJECTS`), comments v2 with a dashed
//! project id, the comments addon setup (OQ-30), `/auth/id` and the login
//! providers (OQ-31), and the roles' grants (OQ-32).

use serde_json::json;

use crate::oracle::probe::{Binding, Gate, Host, Http, Probe, Scratch};

pub(super) fn probes() -> Vec<Probe> {
    vec![
        dataset_create_delete(),
        embeddings_settings(),
        project_post(),
        collaboration_comments(),
        comments_setup(),
        auth(),
        roles(),
        invite_email_validation(),
        webhook_rule_context(),
    ]
}

/// A dataset of the probe's own: the project allows two, `production` and
/// one scratch dataset, so this probe has no scratch dataset besides it.
fn dataset_create_delete() -> Probe {
    let dataset = "/v1/datasets/<dataset>";
    Probe {
        name: "dataset-create-delete",
        settles: "client-unit `datasets > can create dataset with embeddings config`, `can delete dataset`; wire-protocol §14 H1",
        scratch: Scratch::None,
        steps: vec![
            Http::put(
                Host::Project,
                dataset,
                json!({"aclMode": "public", "embeddings": {"enabled": true}}),
            )
            .note("create with embeddings enabled"),
            Http::get(Host::Project, &format!("{dataset}/settings/embeddings"))
                .note("the new dataset's embeddings settings"),
            Http::delete(Host::Project, dataset).note("delete it"),
            Http::delete(Host::Project, dataset).note("delete it again: missing"),
            Http::delete(Host::Project, dataset)
                .note("cleanup")
                .teardown(),
        ],
    }
}

fn embeddings_settings() -> Probe {
    let settings = "/v1/datasets/<dataset>/settings/embeddings";
    Probe {
        name: "embeddings-settings",
        settles: "client-unit `datasets > can edit embeddings settings`; wire-protocol §14 H1",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::get(Host::Project, settings).note("settings of a dataset without embeddings"),
            Http::put(
                Host::Project,
                settings,
                json!({"enabled": false, "projection": "{title}"}),
            )
            .note("a projection while disabled"),
            Http::get(Host::Project, settings).note("settings after a disabled put"),
            Http::put(
                Host::Project,
                settings,
                json!({"enabled": true, "projection": "myProjection"}),
            )
            .note("enable with the client's projection"),
            Http::get(Host::Project, settings).note("settings after enabling"),
            Http::put(
                Host::Project,
                settings,
                json!({"enabled": true, "projection": "{title}"}),
            )
            .note("a second update while the first is in progress"),
        ],
    }
}

fn project_post() -> Probe {
    Probe {
        name: "project-post",
        settles: "client-unit `PROJECTS > does not retry a request with a body and no method (sent as POST)`",
        scratch: Scratch::None,
        steps: vec![
            Http::post(
                Host::Global,
                "/v1/projects/n1f7y",
                json!({"hello": "world"}),
            )
            .note("the client's project id, not ours"),
            Http::post(
                Host::Global,
                "/v1/projects/<projectId>",
                json!({"hello": "world"}),
            )
            .note("our project"),
        ],
    }
}

/// `POST /v2026-07-18/collaboration/comments` with the client's body.
fn create_comment(host: Host, org: &str, resource: &str) -> Http {
    Http::post(
        host,
        "/v2026-07-18/collaboration/comments",
        json!({"target": {"documentId": "doc-1", "documentType": "article"}, "message": [{"_type": "block", "children": [{"_type": "span", "text": "Hello"}]}]}),
    )
    .query("organizationId", org)
    .query("resourceId", resource)
    .query("resourceType", "dataset")
    .query("clientVersion", "8.17.0")
}

fn collaboration_comments() -> Probe {
    Probe {
        name: "collaboration-comments",
        settles: "client-unit `collaboration.comments > uses resource query parameters#1`, `derives dataset resource …#0`",
        scratch: Scratch::Dataset,
        steps: vec![
            create_comment(Host::Global, "org-123", "project-123.production")
                .note("the client's ids: organization and dashed project not ours"),
            create_comment(Host::Global, "<orgId>", "project-123.production")
                .note("our organization, a dashed project not ours"),
            create_comment(Host::Global, "<orgId>", "<projectId>.<dataset>")
                .note("our organization, project and dataset, global host"),
            create_comment(Host::Project, "<orgId>", "<projectId>.<dataset>")
                .note("the same on the project host"),
            Http::get(Host::Global, "/v2026-07-18/collaboration/comments/query")
                .query(
                    "query",
                    "*[_type == \"sanity.comment\"]{_type, target, message}",
                )
                .query("organizationId", "<orgId>")
                .query("resourceId", "<projectId>.<dataset>")
                .query("resourceType", "dataset")
                .note("the stored comments"),
            Http::delete(Host::Project, "/v2025-02-19/datasets/<dataset>-comments")
                .note("cleanup: the addon dataset, if comments made one")
                .teardown(),
        ],
    }
}

fn comments_setup() -> Probe {
    let setup = "/v2025-02-19/comments/<dataset>/setup";
    Probe {
        name: "comments-setup",
        settles: "OQ-30 (a second comments setup)",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::post_empty(Host::Project, setup).note("first setup"),
            Http::post_empty(Host::Project, setup).note("second setup: the addon exists"),
            Http::get(Host::Project, "/v2025-02-19/projects/<projectId>/datasets")
                .query("datasetProfile", "comments")
                .query("addonFor", "<dataset>")
                .note("the addon as listed"),
            Http::delete(Host::Project, "/v2025-02-19/datasets/<dataset>-comments")
                .note("cleanup: the addon dataset")
                .teardown(),
        ],
    }
}

fn auth() -> Probe {
    Probe {
        name: "auth",
        settles: "OQ-31 (`/auth/id` body for a Bearer token), the login provider list",
        scratch: Scratch::None,
        steps: vec![
            Http::get(Host::Global, "/v2021-06-07/users/me")
                .note("the token's user (its id is <userId>)"),
            Http::get(Host::Project, "/v1/auth/id").note("a robot token"),
            Http::get(Host::Project, "/v1/auth/providers").note("the login providers"),
        ],
    }
}

fn roles() -> Probe {
    Probe {
        name: "roles",
        settles: "OQ-32 (the built-in roles' grants), the dataset `/acl` of a custom-role robot",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::get(Host::Global, "/v2021-06-07/projects/<projectId>/roles")
                .note("the project's roles"),
            Http::get(
                Host::Project,
                "/v2025-02-19/projects/<projectId>/datasets/<dataset>/acl",
            )
            .note("the token's grants on a dataset"),
        ],
    }
}

/// Malformed invite e-mail addresses (no `@`, empty, spaces, missing domain):
/// never valid addresses, so none can send mail or leave a pending invite.
fn invite_email_validation() -> Probe {
    let invite = |email: &str, note: &str| {
        Http::post(
            Host::Global,
            "/v2025-09-22/invitations/project/<projectId>",
            json!({"email": email, "role": "viewer"}),
        )
        .note(note)
    };
    Probe {
        name: "invite-email-validation",
        settles: "2026-12-18-console-validation-from-command-schemas (invite e-mail without `@`)",
        scratch: Scratch::None,
        steps: vec![
            invite("not-an-email", "invite email without @"),
            invite("", "empty invite email"),
            invite("not an email", "invite email with spaces and no @"),
            invite("user@", "invite email with @ and no domain"),
        ],
    }
}

/// Whether webhook `rule.filter` and `rule.projection` accept `identity()` and
/// `sanity::*` at save time. The hook is created disabled (`isDisabledByUser:
/// true`) and deleted in teardown, so no outbound delivery ever happens.
fn webhook_rule_context() -> Probe {
    let hooks = "/v2025-08-04/hooks/projects/<projectId>";
    let hook = "/v2025-08-04/hooks/projects/<projectId>/<hook:1>";
    let patch_rule = |rule: serde_json::Value, note: &str| {
        Http::patch(Host::Global, hook, json!({"rule": rule}))
            .note(note)
            .needs(Gate::Hook)
    };
    Probe {
        name: "webhook-rule-context",
        settles: "2026-12-18-one-evaluation-context (whether webhook rules accept identity() and sanity::*)",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::post(
                Host::Global,
                hooks,
                json!({
                    "type": "document",
                    "name": "oracle-disabled-rule-probe",
                    "dataset": "<dataset>",
                    "url": "https://example.com/oracle-disabled",
                    "apiVersion": "v2025-02-19",
                    "isDisabledByUser": true,
                    "rule": {"on": ["create"], "filter": "_type == \"post\""},
                }),
            )
            .binds(Binding::Hook)
            .note("setup: disabled webhook on scratch dataset")
            .setup()
            .gates(Gate::Hook),
            patch_rule(
                json!({"on": ["create"], "filter": "identity() != null"}),
                "rule.filter calling identity()",
            ),
            patch_rule(
                json!({"on": ["create"], "filter": "_type == \"post\"", "projection": "{ \"id\": identity() }"}),
                "rule.projection calling identity()",
            ),
            patch_rule(
                json!({"on": ["create"], "filter": "sanity::projectId() == \"<projectId>\" && sanity::dataset() == \"<dataset>\""}),
                "rule.filter calling sanity::projectId() and sanity::dataset()",
            ),
            patch_rule(
                json!({"on": ["create"], "filter": "_type == \"post\"", "projection": "{ \"p\": sanity::projectId(), \"d\": sanity::dataset() }"}),
                "rule.projection calling sanity::projectId() and sanity::dataset()",
            ),
            Http::delete(Host::Global, hook)
                .note("cleanup: delete the disabled webhook")
                .teardown()
                .needs(Gate::Hook),
        ],
    }
}
