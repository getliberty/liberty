//! Which front ends offer which commands: local-account commands stay off
//! the console, and content reads stay on the selected project.

use liberty_manage::{Effect, FrontEnd, Requirement, TargetLevel, catalog};

use super::entry;

#[test]
fn local_account_commands_are_isolated_from_the_console() {
    assert_eq!(entry("invite.reissue").target_level(), TargetLevel::Project);
    for entry in catalog() {
        let name = entry.name().as_str();
        let discovery = matches!(
            name,
            "groq.explain"
                | "org.list"
                | "org.get"
                | "project.list"
                | "project.get"
                | "project.overview"
                | "project.usage"
                | "dataset.list"
                | "dataset.mirror.status"
                | "schema.list"
                | "schema.get"
                | "role.list"
                | "member.list"
                | "org_member.list"
                | "principal.me"
                | "user.list"
                | "audit.list"
                | "instance.metrics"
                | "instance.metrics_history"
        );
        // Role-gated Console management actions.
        let console_admin = matches!(
            name,
            "user.cancel_admin_invite"
                | "user.invite_admin"
                | "user.rename"
                | "org.create"
                | "org.update"
                | "org.delete"
                | "project.create"
                | "project.update"
                | "project.content_policy.set"
                | "project.delete"
                | "dataset.create"
                | "dataset.fork"
                | "dataset.edit"
                | "dataset.delete"
                | "dataset.mirror.promote"
                | "cors.list"
                | "cors.add"
                | "cors.delete"
                | "token.list"
                | "token.create"
                | "token.delete"
                | "member.set_role"
                | "member.remove"
                | "org_member.set_role"
                | "org_member.remove"
                | "invite.list"
                | "invite.create"
                | "invite.reissue"
                | "invite.revoke"
                | "access_request.list"
                | "access_request.approve"
                | "access_request.decline"
                | "hook.list"
                | "hook.create"
                | "hook.update"
                | "hook.delete"
                | "hook.messages"
                | "hook.attempts"
        );
        let local_account = matches!(
            name,
            "user.grant_admin"
                | "user.revoke_admin"
                | "user.revoke_sessions"
                | "member.add"
                | "org_member.add"
                | "admin.bootstrap"
        );
        let member_changes = matches!(name, "member.set_role" | "member.remove");
        // Organization roles over the CLI and MCP (`org_member.add` is
        // the local operator's, above).
        let org_members = name.starts_with("org_member.");
        let audit_prune = name == "audit.prune";
        let keys = name.starts_with("key.");
        // The caller's own standing: MCP and the console, never the CLI,
        // whose local operator has no principal.
        let me = name == "principal.me";
        if me {
            assert_eq!(entry.requires(), Requirement::Holder);
            assert!(!entry.exposure().offers(FrontEnd::Cli));
            assert!(!entry.served_over_http());
        }
        let choices = name == "project.choices";
        let invitations = name.starts_with("invite.");
        let requests = name.starts_with("access_request.");
        let dataset_changes = matches!(
            name,
            "dataset.create"
                | "dataset.fork"
                | "dataset.edit"
                | "dataset.delete"
                | "dataset.mirror.promote"
        );
        let org_changes = matches!(name, "org.create" | "org.update" | "org.delete");
        let project_changes = matches!(
            name,
            "project.create" | "project.update" | "project.content_policy.set" | "project.delete"
        );
        let cors = name.starts_with("cors.");
        let tokens = name.starts_with("token.");
        let graphql = name.starts_with("graphql.");
        let hooks = name.starts_with("hook.");
        // The requester's own: Studio's routes, never the CLI or MCP.
        let requester = matches!(
            name,
            "access_request.create" | "access_request.mine" | "access_request.state"
        );
        if requester {
            assert_eq!(entry.requires(), Requirement::Holder, "{name}");
            assert!(entry.served_over_http(), "{name}");
            assert!(!entry.exposure().offers(FrontEnd::Cli), "{name}");
            assert!(!entry.exposure().offers(FrontEnd::Mcp), "{name}");
        }
        assert_eq!(entry.exposure().offers(FrontEnd::LinkedDiscovery), choices);
        let content = matches!(
            name,
            "document.get"
                | "groq.query"
                | "document.create"
                | "document.patch"
                | "document.replace"
                | "version.create"
                | "document.discard"
                | "document.publish"
                | "document.unpublish"
                | "document.delete"
                | "release.create"
                | "release.edit"
                | "release.publish"
                | "release.schedule"
                | "release.unschedule"
                | "release.archive"
                | "release.unarchive"
                | "release.delete"
        );
        assert_eq!(entry.exposure().offers(FrontEnd::ProjectContent), content);
        let check = matches!(name, "permission.check" | "permission.list");
        let http_only = check || name == "alias.list";
        assert_eq!(
            entry.is_implemented(),
            discovery
                || matches!(
                    name,
                    "user.cancel_admin_invite" | "user.invite_admin" | "user.rename"
                )
                || local_account
                || content
                || http_only
                || choices
                || invitations
                || requests
                || dataset_changes
                || org_changes
                || project_changes
                || member_changes
                || org_members
                || me
                || audit_prune
                || keys
                || cors
                || tokens
                || graphql
                || hooks,
            "{name}"
        );
        if check || choices {
            assert_eq!(entry.requires(), Requirement::Holder);
        }
        let isolated = [
            "project.usage",
            "instance.metrics_history",
            "groq.explain",
            "user.list",
            "user.cancel_admin_invite",
            "user.invite_admin",
            "user.rename",
        ];
        if http_only || choices || isolated.contains(&name) {
            assert_eq!(entry.served_over_http(), http_only, "{name}");
            assert!(!entry.exposure().offers(FrontEnd::Cli));
            assert!(!entry.exposure().offers(FrontEnd::Mcp));
        }
        if local_account {
            assert_eq!(entry.requires(), Requirement::LocalOperator);
            assert!(entry.exposure().offers(FrontEnd::Cli));
            assert!(!entry.served_over_http());
            assert!(!entry.exposure().offers(FrontEnd::Mcp));
        }
        assert_eq!(
            entry.exposure().offers(FrontEnd::Console),
            discovery || console_admin,
            "{name}"
        );
        if discovery || http_only || choices {
            assert_eq!(entry.effect(), Effect::Read, "{name}");
        }
    }
}

#[test]
fn content_reads_are_exclusive_to_the_selected_project() {
    use Requirement::{ContentRead, ContentWrite};
    use liberty_core::ContentMcpPolicy::{Drafts, Publish};
    let expected = [
        ("document.get", Effect::Read, ContentRead),
        ("groq.query", Effect::Read, ContentRead),
        ("document.create", Effect::Write, ContentWrite(Drafts)),
        ("document.patch", Effect::Write, ContentWrite(Drafts)),
        ("document.replace", Effect::Write, ContentWrite(Drafts)),
        ("version.create", Effect::Write, ContentWrite(Drafts)),
        (
            "document.discard",
            Effect::Destructive,
            ContentWrite(Drafts),
        ),
        ("document.publish", Effect::Write, ContentWrite(Publish)),
        (
            "document.unpublish",
            Effect::Destructive,
            ContentWrite(Publish),
        ),
        (
            "document.delete",
            Effect::Destructive,
            ContentWrite(Publish),
        ),
        ("release.create", Effect::Write, ContentWrite(Drafts)),
        ("release.edit", Effect::Write, ContentWrite(Drafts)),
        ("release.publish", Effect::Write, ContentWrite(Publish)),
        ("release.schedule", Effect::Write, ContentWrite(Publish)),
        ("release.unschedule", Effect::Write, ContentWrite(Publish)),
        ("release.archive", Effect::Write, ContentWrite(Publish)),
        ("release.unarchive", Effect::Write, ContentWrite(Publish)),
        ("release.delete", Effect::Destructive, ContentWrite(Publish)),
    ];
    for (name, effect, requires) in expected {
        let row = entry(name);
        assert!(row.is_implemented(), "{name}");
        assert_eq!(row.requires(), requires, "{name}");
        assert_eq!(row.effect(), effect, "{name}");
        assert_eq!(row.target_level(), TargetLevel::Dataset, "{name}");
        assert!(!row.served_over_http(), "{name}");
        for other in [FrontEnd::Mcp, FrontEnd::Cli, FrontEnd::Console] {
            assert!(!row.exposure().offers(other), "{name} on {other:?}");
        }
    }
}

#[test]
fn console_instance_commands_require_instance_administration() {
    use liberty_manage::{Command as _, me, organizations, projects};

    for row in catalog().iter().filter(|row| {
        row.target_level() == TargetLevel::Instance && row.exposure().offers(FrontEnd::Console)
    }) {
        let name = row.name();
        if name == me::Get::ENTRY.name() {
            assert!(row.is_console_read());
            assert_eq!(row.requires(), Requirement::Holder);
        } else if [
            organizations::List::ENTRY.name(),
            projects::List::ENTRY.name(),
        ]
        .contains(&name)
        {
            assert!(row.is_console_read());
            assert!(
                matches!(row.requires(), Requirement::FilterByGrant(_)),
                "{name}"
            );
        } else {
            assert!(
                matches!(row.requires(), Requirement::InstanceAdmin(_)),
                "{name}"
            );
        }
    }
}
