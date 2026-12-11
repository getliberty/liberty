//! Every command in the catalog accounts for its input validation contract:
//! - Commands with custom `Validate` rules are exercised with invalid inputs
//!   and must return `Err(ValidationError::Field { .. })`.
//! - Commands whose deserialized field types enforce every constraint have no
//!   unconstrained `string` properties in their JSON schema (except explicitly
//!   documented typed-ID / lookup / query fields).
//! - Placeholder `NotImplemented` commands are listed explicitly.
//!
//! Adding a command to `catalog()` without classifying it here fails this test.

use std::collections::HashSet;

use liberty_manage::{
    Handler, ValidationError, access_requests, catalog, cors, datasets, graphql, hooks, instance,
    invites, members, org_members, organizations, projects, tokens,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{content_validation, entry};

fn rejects_field<C: Handler + DeserializeOwned>(raw: Value, expected_field: &str) {
    let name = C::ENTRY.name();
    let cmd: C = serde_json::from_value(raw)
        .unwrap_or_else(|err| panic!("{name}: failed to deserialize invalid test input: {err}"));
    let err = cmd.validate().expect_err(&format!(
        "{name}: expected validation error for `{expected_field}`"
    ));
    let ValidationError::Field { field, .. } = err else {
        panic!("{name}: expected ValidationError::Field, got {err:?}");
    };
    assert_eq!(field, expected_field, "{name}: wrong field rejected");
}

const VALIDATED: &[&str] = &[
    "org.create",
    "org.update",
    "org_member.set_role",
    "org_member.add",
    "project.create",
    "project.update",
    "dataset.create",
    "dataset.fork",
    "dataset.edit",
    "cors.add",
    "token.create",
    "member.set_role",
    "member.add",
    "invite.create",
    "access_request.create",
    "access_request.approve",
    "graphql.deploy",
    "hook.create",
    "hook.update",
    "hook.messages",
    "hook.attempts",
    "hook.allow_network",
    "hook.remove_network",
    "audit.prune",
    "user.list",
    "user.invite_admin",
    "user.cancel_admin_invite",
    "user.rename",
];

const TYPED_ONLY: &[&str] = &[
    "org.list",
    "org.get",
    "org.delete",
    "org_member.list",
    "org_member.remove",
    "project.list",
    "project.choices",
    "project.get",
    "project.overview",
    "project.usage",
    "project.content_policy.set",
    "project.delete",
    "dataset.list",
    "dataset.delete",
    "dataset.mirror.status",
    "dataset.mirror.promote",
    "alias.list",
    "schema.list",
    "schema.get",
    "cors.list",
    "cors.delete",
    "permission.list",
    "permission.check",
    "principal.me",
    "token.list",
    "token.delete",
    "token.rotate",
    "role.list",
    "member.list",
    "member.remove",
    "invite.list",
    "invite.reissue",
    "invite.revoke",
    "invite.accept",
    "access_request.mine",
    "access_request.state",
    "access_request.list",
    "access_request.decline",
    "graphql.list",
    "graphql.validate",
    "graphql.undeploy",
    "hook.list",
    "hook.get",
    "hook.delete",
    "hook.attempt",
    "hook.list_networks",
    "audit.list",
    "instance.metrics",
    "instance.metrics_history",
    "key.list",
    "key.init",
    "key.rotate",
    "key.rewrap",
    "key.retire",
    "user.grant_admin",
    "user.revoke_admin",
    "user.revoke_sessions",
    "admin.bootstrap",
];

const PLACEHOLDERS: &[&str] = &[];

/// String-shaped properties in `TYPED_ONLY` whose JSON schema omits a pattern:
/// typed Rust IDs (`#[schemars(with = "String")]`, validated on decode) or
/// intentionally unconstrained lookup/query fields.
const ALLOWED_RAW_STRINGS: &[(&str, &str)] = &[
    ("schema.get", "id"),
    ("invite.accept", "code"),
    ("key.rewrap", "after"),
    ("schema.get", "typeName"),
    ("permission.check", "permissions"),
    ("hook.attempt", "attempt"),
    ("graphql.validate", "schema"),
];

#[test]
fn every_catalog_command_accounts_for_validation() {
    let mut classified = HashSet::new();
    for &name in VALIDATED
        .iter()
        .chain(content_validation::VALIDATED)
        .chain(TYPED_ONLY)
        .chain(content_validation::TYPED_ONLY)
        .chain(PLACEHOLDERS)
    {
        assert!(classified.insert(name), "{name} listed twice");
    }
    let catalog_names: HashSet<&str> = catalog().iter().map(|e| e.name().as_str()).collect();
    let missing: Vec<_> = catalog_names.difference(&classified).copied().collect();
    assert!(
        missing.is_empty(),
        "unclassified catalog commands: {missing:?}"
    );
    let extra: Vec<_> = classified.difference(&catalog_names).copied().collect();
    assert!(
        extra.is_empty(),
        "stale commands in validation test: {extra:?}"
    );

    for &name in TYPED_ONLY.iter().chain(content_validation::TYPED_ONLY) {
        let schema = serde_json::to_value(entry(name).input_schema()).unwrap();
        let Some(props) = schema.get("properties").and_then(Value::as_object) else {
            continue;
        };
        for (field, prop) in props {
            if super::schema_is_unconstrained_string(prop) {
                let allowed = ALLOWED_RAW_STRINGS.contains(&(name, field.as_str()))
                    || content_validation::ALLOWED_RAW_STRINGS.contains(&(name, field.as_str()));
                assert!(
                    allowed,
                    "{name}.{field} is an unconstrained string in a TYPED_ONLY command"
                );
            }
        }
    }
}

#[test]
fn every_validated_command_rejects_invalid_input() {
    rejects_field::<instance::CancelAdminInvite>(json!({"email":"no address"}), "email");
    rejects_field::<instance::InviteAdmin>(json!({"email":"no address"}), "email");
    rejects_field::<instance::RenameUser>(json!({"user":"ann","name":" "}), "name");
    rejects_field::<instance::UserList>(json!({"search":"\0"}), "search");
    rejects_field::<hooks::Update>(json!({"project": "p1", "hook": "h1", "url": "bad"}), "url");
    rejects_field::<hooks::Update>(json!({"project": "p1", "hook": "h1", "name": " "}), "name");
    rejects_field::<hooks::Update>(
        json!({"project": "p1", "hook": "h1", "rule": {"on": []}}),
        "rule",
    );
    rejects_field::<hooks::Messages>(json!({"project": "p1", "hook": "h1", "limit": 0}), "limit");
    rejects_field::<hooks::Attempts>(
        json!({"project": "p1", "hook": "h1", "limit": 999}),
        "limit",
    );
    rejects_field::<org_members::SetRole>(
        json!({"organization": "org1", "user": "u1", "role": "bogus"}),
        "role",
    );
    rejects_field::<org_members::Add>(
        json!({"organization": "org1", "user": "u1", "role": "bogus"}),
        "role",
    );
    rejects_field::<organizations::Create>(json!({"name": "   "}), "name");
    rejects_field::<organizations::Create>(json!({"name": "Acme", "slug": "Bad_Slug"}), "slug");
    rejects_field::<organizations::Update>(json!({"organization": "org1"}), "name");
    rejects_field::<organizations::Update>(json!({"organization": "org1", "slug": "-bad"}), "slug");
    rejects_field::<projects::Create>(
        json!({"organization": "org1", "display_name": "   "}),
        "display_name",
    );
    rejects_field::<projects::Update>(
        json!({"project": "p1", "display_name": "   "}),
        "display_name",
    );
    rejects_field::<datasets::Create>(
        json!({
            "project": "p1",
            "dataset": "d1",
            "embeddings": {"enabled": true, "projection": "x".repeat(70_000)}
        }),
        "embeddings.projection",
    );
    rejects_field::<datasets::Edit>(json!({"project": "p1", "dataset": "d1"}), "acl_mode");
    rejects_field::<datasets::Fork>(
        json!({"project": "p1", "source": "production", "target": "production"}),
        "target",
    );
    rejects_field::<datasets::Fork>(
        json!({
            "project": "p1",
            "source": "production",
            "target": "staging",
            "atTime": "2026-01-01T00:00:00Z",
            "atRevision": "tx-1"
        }),
        "atRevision",
    );
    rejects_field::<cors::Add>(
        json!({"project": "p1", "origin": "not a url", "allow_credentials": false}),
        "origin",
    );
    rejects_field::<tokens::Create>(
        json!({"project": "p1", "label": "   ", "roles": ["editor"]}),
        "label",
    );
    rejects_field::<members::SetRole>(
        json!({"project": "p1", "user": "u1", "role": "bad role!"}),
        "role",
    );
    rejects_field::<members::Add>(
        json!({"project": "p1", "user": "u1", "role": "bad role!"}),
        "role",
    );
    rejects_field::<invites::Create>(
        json!({"project": "p1", "email": "", "role": "editor"}),
        "email",
    );
    rejects_field::<access_requests::Create>(
        json!({"project": "p1", "kind": "access", "note": "bad\0null"}),
        "note",
    );
    rejects_field::<access_requests::Approve>(
        json!({"project": "p1", "request": "req1", "role": "bad role!"}),
        "role",
    );
    rejects_field::<graphql::Deploy>(
        json!({"project": "p1", "dataset": "d1", "tag": "default", "schema": {"types": []}}),
        "schema",
    );
    rejects_field::<hooks::Create>(
        json!({
            "project": "p1", "name": "Deploy", "dataset": "*",
            "url": "not a url", "api_version": "v1", "rule": {"on": ["create"]}
        }),
        "url",
    );
    rejects_field::<hooks::AllowNetwork>(json!({"cidr": "0.0.0.0/0"}), "cidr");
    rejects_field::<hooks::RemoveNetwork>(json!({"cidr": "not-a-cidr"}), "cidr");
    rejects_field::<instance::AuditPrune>(json!({"retentionDays": 0}), "retentionDays");
}
