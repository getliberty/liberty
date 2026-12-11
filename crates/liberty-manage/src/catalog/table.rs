//! The command catalog: one row per command, the one home of its name,
//! effect, authorization, target level, HTTP route, exposure and output
//! type (structure §6). Front ends read [`catalog`]; nothing else lists
//! commands.
//!
//! A row reads `<input type> => <output type>, "<name>", <effect>,
//! <requirement>, <target level>, <HTTP route>, <exposure>;`. The target
//! level names the input fields the target is read from: `instance` (none),
//! `organization`, `project`, `dataset` (`project` and `dataset`). The
//! output is one token: a type name, or a parenthesised type
//! (`(Vec<CorsOrigin>)`). A row whose output is `NotImplemented` gets a
//! generated [`Handler`] that answers `Error::NotImplemented` after the
//! whole pipeline has run; the command's task replaces the output and
//! implements `Handler` itself.

use std::any::TypeId;

use liberty_core::{ContentMcpPolicy, DatasetScope};

use crate::catalog::command::Command;
use crate::catalog::entry::{
    CatalogEntry, CommandName, Effect, Exposure, FrontEnd::Cli, FrontEnd::Mcp, Route, TargetLevel,
};
use crate::catalog::family::ApiFamily;
use crate::catalog::family::ApiFamily::{
    Access, AccessRequests, Cors, Datasets, Grants, Graphql, Invitations, Organizations, Projects,
    Schemas, Webhooks,
};
use crate::catalog::requirement::{Requirement, grant};
use crate::command::access_requests as requests;
use crate::command::{
    content, cors, datasets, graphql, hooks, instance, invites, me, members, org_members,
    organizations, permissions, projects, schemas, tokens,
};
use crate::policy::Action::{Attach, Create, Delete, Invite, Manage, Read, Update};
use crate::policy::Resource::{
    Organization, OrganizationMembers, OrganizationProjects, Project, ProjectCors, ProjectDatasets,
    ProjectGraphql, ProjectMembers, ProjectRoles, ProjectTokens, ProjectWebhooks,
};
use crate::policy::ResourcePermission;
use crate::service::runner;
use crate::tenancy::Target;

// Operational telemetry is stricter than the hosted usage/billing grant.
const TELEMETRY_READ: Requirement =
    Requirement::ProjectPermission(liberty_auth::ProjectPermission::InspectTelemetry);

const SCHEMA_READ: Requirement =
    Requirement::ProjectPermission(liberty_auth::ProjectPermission::ManageSchemas);

/// On the `liberty` CLI and MCP, and sent by `sanity <command>`.
const fn sanity(command: &'static str) -> Exposure {
    Exposure::on(&[Cli, Mcp], Some(command))
}

/// On the `liberty` CLI and MCP only.
const OURS: Exposure = Exposure::on(&[Cli, Mcp], None);

/// On the in-process `liberty` CLI only: a stolen token must not be able
/// to erase the audit trail, change keys or open the SSRF guard remotely.
const CLI_ONLY: Exposure = Exposure::on(&[Cli], None);

/// On MCP and the console: a holder read the local operator, who has no
/// principal to describe, cannot run.
const HOLDER_SELF: Exposure = Exposure::on(&[Mcp], None).with_console();

/// Over Sanity's HTTP API only.
const HTTP_ONLY: Exposure = Exposure::on(&[], None);

/// Sanity has no route for it.
const NO_ROUTE: Route = Route::LibertyOnly;

/// Served by Sanity's `family`, at the family's CLI version.
const fn http(family: ApiFamily) -> Route {
    Route::Sanity {
        family,
        version: None,
    }
}

impl organizations::List {
    /// The catalog filter, also applied to each returned organization.
    pub(crate) const FILTER: ResourcePermission = ResourcePermission {
        resource: Organization,
        action: Read,
    };
}

impl projects::List {
    /// The catalog filter, also applied to each returned project.
    pub(crate) const FILTER: ResourcePermission = ResourcePermission {
        resource: Project,
        action: Read,
    };
}

const CONSOLE_ONLY: Exposure = Exposure::on(&[super::FrontEnd::Console], None);
const CONTENT: Exposure = Exposure::on(&[super::FrontEnd::ProjectContent], None);
const DRAFTS: Requirement = Requirement::ContentWrite(ContentMcpPolicy::Drafts);
const PUBLISH: Requirement = Requirement::ContentWrite(ContentMcpPolicy::Publish);

commands! {
    content::Get => (serde_json::Value), "document.get", Read, Requirement::ContentRead, dataset, NO_ROUTE, CONTENT, content;
    content::Query => (serde_json::Value), "groq.query", Read, Requirement::ContentRead, dataset, NO_ROUTE, CONTENT, content;
    content::Explain => (content::ExplainResult), "groq.explain", Read, grant(ProjectDatasets, Read), dataset, NO_ROUTE, CONSOLE_ONLY, groq_explain;
    content::DocumentCreate => (serde_json::Value), "document.create", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentPatch => (serde_json::Value), "document.patch", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentReplace => (serde_json::Value), "document.replace", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::VersionCreate => (serde_json::Value), "version.create", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentDiscard => (serde_json::Value), "document.discard", Destructive, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentPublish => (serde_json::Value), "document.publish", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentUnpublish => (serde_json::Value), "document.unpublish", Destructive, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::DocumentDelete => (serde_json::Value), "document.delete", Destructive, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseCreate => (serde_json::Value), "release.create", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseEdit => (serde_json::Value), "release.edit", Write, DRAFTS, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleasePublish => (serde_json::Value), "release.publish", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseSchedule => (serde_json::Value), "release.schedule", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseUnschedule => (serde_json::Value), "release.unschedule", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseArchive => (serde_json::Value), "release.archive", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseUnarchive => (serde_json::Value), "release.unarchive", Write, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;
    content::ReleaseDelete => (serde_json::Value), "release.delete", Destructive, PUBLISH, dataset, NO_ROUTE, CONTENT, content_write;

    organizations::List => (Vec<organizations::Summary>), "org.list", Read, Requirement::FilterByGrant(organizations::List::FILTER), instance, http(Organizations), sanity("organizations list").with_console();
    organizations::Get => (organizations::Summary), "org.get", Read, grant(Organization, Read), organization, http(Organizations), sanity("organizations get").with_console();
    organizations::Create => (organizations::Created), "org.create", Write, Requirement::InstanceAdmin(Create), instance, http(Organizations), sanity("organizations create").with_console();
    organizations::Update => (organizations::Summary), "org.update", Write, grant(Organization, Update), organization, http(Organizations), sanity("organizations update").with_console();
    organizations::Delete => (()), "org.delete", Destructive, grant(Organization, Delete), organization, http(Organizations), sanity("organizations delete").with_console();
    org_members::List => (Vec<org_members::Listed>), "org_member.list", Read, grant(OrganizationMembers, Read), organization, NO_ROUTE, OURS.with_console();
    org_members::SetRole => (org_members::Summary), "org_member.set_role", Write, grant(OrganizationMembers, Update), organization, NO_ROUTE, OURS.with_console();
    org_members::Remove => (()), "org_member.remove", Destructive, grant(OrganizationMembers, Delete), organization, NO_ROUTE, OURS.with_console();
    org_members::Add => (org_members::Summary), "org_member.add", Write, Requirement::LocalOperator, organization, NO_ROUTE, CLI_ONLY;

    projects::List => (Vec<projects::Summary>), "project.list", Read, Requirement::FilterByGrant(projects::List::FILTER), instance, http(Projects), sanity("projects list").with_console();
    projects::Choices => (Vec<projects::Summary>), "project.choices", Read, Requirement::Holder, instance, NO_ROUTE, Exposure::on(&[super::FrontEnd::LinkedDiscovery], None);
    projects::Get => (projects::Summary), "project.get", Read, grant(Project, Read), project, http(Projects), OURS.with_console();
    projects::Overview => (projects::ProjectOverview), "project.overview", Read, grant(Project, Read), project, NO_ROUTE, OURS.with_console();
    projects::Create => (projects::Created), "project.create", Write, grant(OrganizationProjects, Attach), organization, Route::Sanity { family: Projects, version: Some(liberty_core::api_version!(2025, 5, 14)) }, sanity("projects create").with_console();
    instance::ProjectUsage => (instance::HistoryResult), "project.usage", Read, TELEMETRY_READ, project, NO_ROUTE, CONSOLE_ONLY;
    projects::Update => (projects::Summary), "project.update", Write, grant(Project, Update), project, http(Projects), OURS.with_console();
    projects::SetContentPolicy => (projects::Summary), "project.content_policy.set", Write, grant(Project, Update), project, NO_ROUTE, OURS.with_console();
    projects::Delete => (()), "project.delete", Destructive, grant(Project, Delete), project, http(Projects), OURS.with_console();

    datasets::List => (Vec<datasets::Listed>), "dataset.list", Read, grant(ProjectDatasets, Read), project, http(Datasets), sanity("datasets list").with_console();
    datasets::Create => (datasets::Summary), "dataset.create", Write, grant(ProjectDatasets, Create), dataset, http(Datasets), sanity("datasets create").with_console();
    datasets::Fork => (datasets::Forked), "dataset.fork", Write, grant(ProjectDatasets, Create), project, NO_ROUTE, OURS.with_console();
    datasets::Edit => (datasets::Edited), "dataset.edit", Write, grant(ProjectDatasets, Update), dataset, http(Datasets), sanity("datasets visibility set").with_console();
    datasets::Delete => (datasets::Removal), "dataset.delete", Destructive, grant(ProjectDatasets, Delete), dataset, http(Datasets), sanity("datasets delete").with_console();
    datasets::MirrorStatus => (Option<datasets::MirrorInfo>), "dataset.mirror.status", Read, grant(ProjectDatasets, Read), dataset, NO_ROUTE, OURS.with_console();
    datasets::MirrorPromote => (datasets::MirrorPromoted), "dataset.mirror.promote", Destructive, grant(ProjectDatasets, Update), dataset, NO_ROUTE, OURS.with_console();
    datasets::AliasList => ([(); 0]), "alias.list", Read, grant(ProjectDatasets, Read), project, http(Datasets), HTTP_ONLY;

    schemas::List => (Vec<schemas::Summary>), "schema.list", Read, SCHEMA_READ, dataset, http(Schemas), sanity("schemas list").with_console();
    schemas::Get => (Option<schemas::Retrieved>), "schema.get", Read, SCHEMA_READ, dataset, http(Schemas), OURS.with_console();

    cors::List => (Vec<cors::Origin>), "cors.list", Read, grant(ProjectCors, Read), project, http(Cors), sanity("cors list").with_console();
    cors::Add => (cors::Origin), "cors.add", Write, grant(ProjectCors, Create), project, http(Cors), sanity("cors add").with_console();
    cors::Delete => (()), "cors.delete", Destructive, grant(ProjectCors, Delete), project, http(Cors), sanity("cors delete").with_console();

    permissions::List => (permissions::Grants), "permission.list", Read, Requirement::Holder, instance, http(Grants), HTTP_ONLY;
    permissions::Check => (std::collections::BTreeMap<String, bool>), "permission.check", Read, Requirement::Holder, instance, http(Access), HTTP_ONLY;
    me::Get => (me::Standing), "principal.me", Read, Requirement::Holder, instance, NO_ROUTE, HOLDER_SELF;

    tokens::List => (Vec<tokens::Robot>), "token.list", Read, grant(ProjectTokens, Read), project, http(Access), sanity("tokens list").with_console();
    tokens::Create => (tokens::RobotWithToken), "token.create", Write, grant(ProjectTokens, Create), project, http(Access), sanity("tokens create").with_console();
    tokens::Delete => (()), "token.delete", Destructive, grant(ProjectTokens, Delete), project, http(Access), sanity("tokens delete").with_console();
    tokens::Rotate => (tokens::RobotWithToken), "token.rotate", Write, Requirement::Holder, instance, http(Access), sanity("tokens rotate");
    tokens::RoleList => (Vec<tokens::BuiltinRole>), "role.list", Read, grant(ProjectRoles, Read), project, http(Access), OURS.with_console();

    members::List => (Vec<members::Listed>), "member.list", Read, grant(ProjectMembers, Read), project, http(Projects), sanity("users list").with_console();
    members::SetRole => (members::Summary), "member.set_role", Write, grant(ProjectMembers, Update), project, http(Projects), OURS.with_console();
    members::Remove => (()), "member.remove", Destructive, grant(ProjectMembers, Delete), project, http(Projects), OURS.with_console();
    members::Add => (members::Summary), "member.add", Write, Requirement::LocalOperator, project, NO_ROUTE, CLI_ONLY;
    invites::Create => (invites::Issued), "invite.create", Write, grant(ProjectMembers, Invite), project, http(Invitations), sanity("users invite").with_console(), invitation;
    invites::List => (Vec<invites::Invitation>), "invite.list", Read, grant(ProjectMembers, Read), project, http(Invitations), OURS.with_console();
    invites::Reissue => (invites::Issued), "invite.reissue", Write, grant(ProjectMembers, Invite), project, NO_ROUTE, OURS.with_console(), invitation;
    invites::Revoke => (()), "invite.revoke", Destructive, grant(ProjectMembers, Invite), project, http(Invitations), OURS.with_console();
    invites::Accept => (invites::Joined), "invite.accept", Write, Requirement::Holder, instance, NO_ROUTE, HTTP_ONLY;
    requests::Create => (requests::AccessRequest), "access_request.create", Write, Requirement::Holder, instance, http(AccessRequests), HTTP_ONLY;
    requests::Mine => (Vec<requests::AccessRequest>), "access_request.mine", Read, Requirement::Holder, instance, http(AccessRequests), HTTP_ONLY;
    requests::State => (requests::Eligibility), "access_request.state", Read, Requirement::Holder, instance, http(AccessRequests), HTTP_ONLY;
    requests::List => (Vec<requests::AccessRequest>), "access_request.list", Read, grant(ProjectMembers, Read), project, NO_ROUTE, OURS.with_console();
    requests::Approve => (requests::AccessRequest), "access_request.approve", Write, grant(ProjectMembers, Invite), project, NO_ROUTE, OURS.with_console();
    requests::Decline => (requests::AccessRequest), "access_request.decline", Write, grant(ProjectMembers, Update), project, NO_ROUTE, OURS.with_console();

    graphql::List => (Vec<graphql::Api>), "graphql.list", Read, grant(Project, Read), project, http(Graphql), sanity("graphql list");
    graphql::Validate => (graphql::Validation), "graphql.validate", Read, grant(ProjectGraphql, Manage), dataset, http(Graphql), OURS;
    graphql::Deploy => (graphql::Api), "graphql.deploy", Write, grant(ProjectGraphql, Manage), dataset, http(Graphql), sanity("graphql deploy");
    graphql::Undeploy => (()), "graphql.undeploy", Destructive, grant(ProjectGraphql, Manage), dataset, http(Graphql), sanity("graphql undeploy");

    hooks::List => (Vec<hooks::Hook>), "hook.list", Read, grant(ProjectWebhooks, Read), project, http(Webhooks), sanity("hooks list").with_console();
    hooks::Get => (hooks::Hook), "hook.get", Read, grant(ProjectWebhooks, Read), project, http(Webhooks), OURS;
    hooks::Create => (hooks::HookWithSecret), "hook.create", Write, grant(ProjectWebhooks, Create), project, http(Webhooks), OURS.with_console();
    hooks::Update => (hooks::Hook), "hook.update", Write, grant(ProjectWebhooks, Update), project, http(Webhooks), OURS.with_console();
    hooks::Delete => (()), "hook.delete", Destructive, grant(ProjectWebhooks, Delete), project, http(Webhooks), sanity("hooks delete").with_console();
    hooks::Messages => (Vec<hooks::Message>), "hook.messages", Read, grant(ProjectWebhooks, Read), project, http(Webhooks), sanity("hooks logs").with_console();
    hooks::Attempts => (Vec<hooks::DeliveryAttempt>), "hook.attempts", Read, grant(ProjectWebhooks, Read), project, http(Webhooks), OURS.with_console();
    hooks::Attempt => (hooks::DeliveryAttempt), "hook.attempt", Read, grant(ProjectWebhooks, Read), project, http(Webhooks), sanity("hooks attempt");
    hooks::AllowNetwork => (hooks::NetworkAllowed), "hook.allow_network", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CLI_ONLY;
    hooks::RemoveNetwork => (hooks::NetworkRemoved), "hook.remove_network", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CLI_ONLY;
    hooks::ListNetworks => (Vec<String>), "hook.list_networks", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, CLI_ONLY;

    instance::AuditList => (Vec<instance::AuditSummary>), "audit.list", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, OURS.with_console();
    instance::MetricsHistory => (instance::HistoryResult), "instance.metrics_history", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, CONSOLE_ONLY;
    instance::Metrics => (instance::RuntimeMetricsSnapshot), "instance.metrics", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, OURS.with_console();
    instance::AuditPrune => (instance::Pruned), "audit.prune", Destructive, Requirement::InstanceAdmin(Delete), instance, NO_ROUTE, CLI_ONLY;
    instance::KeyList => (Vec<instance::KeySummary>), "key.list", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, OURS;
    instance::KeyInit => (instance::Registered), "key.init", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CLI_ONLY;
    instance::KeyRotate => (instance::Rotated), "key.rotate", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CLI_ONLY;
    instance::KeyRewrap => (instance::Rewrapped), "key.rewrap", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CLI_ONLY;
    instance::KeyRetire => (()), "key.retire", Destructive, Requirement::InstanceAdmin(Delete), instance, NO_ROUTE, CLI_ONLY;
    instance::CancelAdminInvite => (()), "user.cancel_admin_invite", Write, Requirement::InstanceAdmin(Invite), instance, NO_ROUTE, CONSOLE_ONLY;
    instance::InviteAdmin => (instance::AdminIssued), "user.invite_admin", Write, Requirement::InstanceAdmin(Invite), instance, NO_ROUTE, CONSOLE_ONLY, invitation;
    instance::RenameUser => (instance::RenameUser), "user.rename", Write, Requirement::InstanceAdmin(Update), instance, NO_ROUTE, CONSOLE_ONLY;
    instance::UserList => (Vec<instance::UserSummary>), "user.list", Read, Requirement::InstanceAdmin(Read), instance, NO_ROUTE, CONSOLE_ONLY;
    instance::GrantAdmin => (()), "user.grant_admin", Write, Requirement::LocalOperator, instance, NO_ROUTE, CLI_ONLY;
    instance::RevokeAdmin => (()), "user.revoke_admin", Destructive, Requirement::LocalOperator, instance, NO_ROUTE, CLI_ONLY;
    instance::RevokeSessions => (u64), "user.revoke_sessions", Destructive, Requirement::LocalOperator, instance, NO_ROUTE, CLI_ONLY;
    instance::AdminBootstrap => (instance::Bootstrapped), "admin.bootstrap", Write, Requirement::LocalOperator, instance, NO_ROUTE, CLI_ONLY;
}

/// Every command, in table order.
pub fn catalog() -> &'static [CatalogEntry] {
    CATALOG
}
