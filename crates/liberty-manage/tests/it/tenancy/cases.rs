//! One tenancy case per catalog command: the target it names when given a
//! project's ids, and the store statement it runs (where its task has one).
//! A task that adds a command or a store statement adds its case here;
//! `every_command_has_a_tenancy_case` fails until it does.

use std::future::Future;
use std::pin::Pin;

use liberty_core::{
    AccessRequestId, AclMode, ContentMcpPolicy, DatasetScope, InviteId, RobotId, UserId,
};
use liberty_manage::{
    Command as _, Target, access_requests as requests, cors, datasets, graphql, hooks, instance,
    invites, members, org_members, organizations, projects, schemas, tokens,
};
use liberty_store::{
    AccessRequestStatus, AttemptFilter, AuditActorKind, DatasetChange, ForkDataset,
    InvitationDraft, LogPage, ManageCatalog, NewDataset, OrganizationChange, ProjectDraft,
    RobotDraft, StoreError, TenantScope,
};
use serde_json::value::RawValue;
use sqlx::PgConnection;

use super::hook_inputs::{hook_create, hook_settings, hook_update};
use super::world::Project;

/// What a command acts on.
pub(crate) enum Names {
    /// A tenant: the target the command's input names for `project`.
    Tenant(fn(&Project) -> Target),
    /// The instance (a list filtered to the scope, or instance
    /// administration): no tenant to name.
    Instance,
}

/// The future of one store statement.
pub(crate) type Run<'a> = Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 'a>>;

/// The store statement a command runs, as `scope`'s principal, against
/// `project`'s ids.
pub(crate) type Probe = for<'a> fn(&'a mut PgConnection, &'a TenantScope, &'a Project) -> Run<'a>;

/// One command's tenancy case.
pub(crate) struct Case {
    pub(crate) name: &'static str,
    pub(crate) names: Names,
    pub(crate) store: Option<Probe>,
}

pub(super) const fn tenant(name: &'static str, target: fn(&Project) -> Target) -> Case {
    Case {
        name,
        names: Names::Tenant(target),
        store: None,
    }
}

const fn stored(name: &'static str, target: fn(&Project) -> Target, probe: Probe) -> Case {
    Case {
        name,
        names: Names::Tenant(target),
        store: Some(probe),
    }
}

pub(super) const fn instance(name: &'static str) -> Case {
    Case {
        name,
        names: Names::Instance,
        store: None,
    }
}

fn robot() -> RobotId {
    "r1".parse().unwrap()
}
fn user() -> UserId {
    "u1".parse().unwrap()
}
fn invite() -> InviteId {
    "i1".parse().unwrap()
}
fn request() -> AccessRequestId {
    "ar1".parse().unwrap()
}

/// A specification for a case that only names its target (not a valid one).
fn spec() -> graphql::Specification {
    let raw = RawValue::from_string("{}".to_owned()).unwrap();
    graphql::Specification::compile(raw, &liberty_core::GraphqlLimits::DEFAULT)
}

const VALID_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// A viewer robot.
fn robot_draft() -> RobotDraft<'static> {
    static ID: std::sync::LazyLock<RobotId> = std::sync::LazyLock::new(|| "fresh".parse().unwrap());
    RobotDraft {
        id: &ID,
        label: "ci",
        token_sha256: &[8; 32],
        created_by: "a",
        expires_at: None,
        role_names: &["viewer"],
    }
}

/// An invitation to `project` as its viewer.
fn draft(project: &Project) -> InvitationDraft<'_> {
    static ID: std::sync::LazyLock<InviteId> =
        std::sync::LazyLock::new(|| "fresh".parse().unwrap());
    InvitationDraft {
        id: &ID,
        project: &project.id,
        email: "new@example.test",
        role_name: "viewer",
        invited_by: (AuditActorKind::User, "a"),
        code_sha256: &[9; 32],
        valid_for: VALID_FOR,
    }
}

/// Every command's case.
#[rustfmt::skip]
pub(crate) fn cases() -> Vec<Case> {
    let mut all = vec![
        stored("org.get", |p| organizations::Get { organization: p.organization.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::organization(m, s, &p.organization).await.map(drop) })),
        stored("org.update", |p| organizations::Update { organization: p.organization.clone(), name: Some("X".into()), slug: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::update_organization(m, s, &p.organization, OrganizationChange { name: Some("X"), slug: None }).await.map(drop) })),
        stored("org.delete", |p| organizations::Delete { organization: p.organization.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::lock_organization_for_delete(m, s, &p.organization).await?; ManageCatalog::delete_organization(m, s, &p.organization).await.map(drop) })),
        stored("org_member.list", |p| org_members::List { organization: p.organization.clone(), after: None, limit: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::organization_member_page(m, s, &p.organization, None, std::num::NonZeroU8::MAX).await.map(drop) })),
        stored("org_member.set_role", |p| org_members::SetRole { organization: p.organization.clone(), user: user(), role: "member".into() }.target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::lock_organization_member(m, s, &p.organization, &user()).await?;
                ManageCatalog::lock_organization_role_holders(m, s, &p.organization, "administrator").await?;
                ManageCatalog::set_organization_member_role(m, s, (&p.organization, &user()), "member").await.map(drop)
            })),
        stored("org_member.add", |p| org_members::Add { organization: p.organization.clone(), user: user(), role: "member".into() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::add_organization_member(m, s, (&p.organization, &user()), "member").await.map(drop) })),
        stored("org_member.remove", |p| org_members::Remove { organization: p.organization.clone(), user: user() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::remove_organization_member(m, s, &p.organization, &user()).await.map(drop) })),

        stored("project.get", |p| projects::Get { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::project(m, s, &p.id).await.map(drop) })),
        stored("project.overview", |p| projects::Overview { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::member_counts(m, s, &p.id).await?; ManageCatalog::robot_count(m, s, &p.id).await?;
                ManageCatalog::dataset_activity(m, s, &p.id, std::num::NonZeroU8::MIN, 1).await?; ManageCatalog::webhook_health(m, s, &p.id, std::time::Duration::ZERO, 1).await.map(drop) })),
        stored("project.usage", |p| instance::ProjectUsage { project: p.id.clone(), window: instance::HistoryWindow::Day, metric: instance::UsageMetric::Requests, previous: false }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::project(m, s, &p.id).await.map(drop) })),
        stored("project.create", |p| projects::Create { organization: p.organization.clone(), display_name: "X".into(), create_default_cors_origin: true }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::create_project(m, s, &ProjectDraft { organization: &p.organization, display_name: "X", first_member: None, first_cors_origin: None }).await.map(drop) })),
        stored("project.update", |p| projects::Update { project: p.id.clone(), display_name: "X".into() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::update_project(m, s, &p.id, "X").await.map(drop) })),
        stored("project.content_policy.set", |p| projects::SetContentPolicy { project: p.id.clone(), policy: ContentMcpPolicy::Read }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::set_project_content_mcp_policy(m, s, &p.id, ContentMcpPolicy::Read).await.map(drop) })),
        stored("project.delete", |p| projects::Delete { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::lock_project_for_delete(m, s, &p.id).await?; ManageCatalog::delete_project(m, s, &p.id).await.map(drop) })),

        stored("dataset.list", |p| datasets::List { project: p.id.clone(), after: None, limit: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::datasets(m, s, &p.id).await.map(drop) })),
        stored("dataset.create", |p| datasets::Create { project: p.id.clone(), dataset: "fresh".parse().unwrap(), acl_mode: datasets::Visibility::Public, description: None, embeddings: datasets::Embeddings::default() }.target(),
            |m, s, p| Box::pin(async move {
                let fresh = DatasetScope { project: p.id.clone(), dataset: "fresh".parse().unwrap() };
                ManageCatalog::create_dataset(m, s, &NewDataset::new(&fresh, AclMode::Public, "x")).await.map(drop)
            })),
        stored("dataset.fork", |p| datasets::Fork { project: p.id.clone(), source: p.datasets[0].clone(), target: "forked".parse().unwrap(), acl_mode: None, description: None, at_time: None, at_revision: None }.target(),
            |m, s, p| Box::pin(async move {
                let target = "forked".parse().unwrap();
                ManageCatalog::fork_dataset(m, s, &ForkDataset { project: &p.id, source: &p.datasets[0], target: &target, acl: None, description: None, at: None, created_by: "x" }).await.map(drop)
            })),
        stored("dataset.edit", |p| datasets::Edit { project: p.id.clone(), dataset: p.datasets[0].clone(), acl_mode: Some(datasets::Visibility::Private), description: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::edit_dataset(m, s, &p.dataset(), DatasetChange { acl: Some(AclMode::Private), description: None }).await.map(drop) })),
        stored("dataset.delete", |p| datasets::Delete { project: p.id.clone(), dataset: p.datasets[0].clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::delete_dataset(m, s, &p.dataset()).await })),
        stored("dataset.mirror.status", |p| datasets::MirrorStatus { project: p.id.clone(), dataset: p.datasets[0].clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::mirror_state(m, s, &p.dataset()).await.map(drop) })),
        stored("dataset.mirror.promote", |p| datasets::MirrorPromote { project: p.id.clone(), dataset: p.datasets[0].clone(), force: false }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::promote_mirror(m, s, &p.dataset(), false).await.map(drop) })),
        tenant("alias.list", |p| datasets::AliasList { project: p.id.clone() }.target()),

        stored("schema.list", |p| schemas::List { project:p.id.clone(), dataset:p.datasets[0].clone() }.target(),
            |m,s,p| Box::pin(async move { ManageCatalog::schema_summaries(m,s,&p.dataset()).await.map(drop) })),
        stored("schema.get", |p| schemas::Get { project:p.id.clone(), dataset:p.datasets[0].clone(),id:"_.schemas.default".parse().unwrap(), type_name:None }.target(),
            |m,s,p| Box::pin(async move { ManageCatalog::workspace_manifest(m,s,&p.dataset(),&"_.schemas.default".parse().unwrap()).await.map(drop) })),

        stored("cors.list", |p| cors::List { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::cors_origins(m, s, &p.id).await.map(drop) })),
        stored("cors.add", |p| cors::Add { project: p.id.clone(), origin: String::new(), allow_credentials: false }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::add_cors_origin(m, s, &p.id, "https://new.example.test", false).await.map(drop) })),
        stored("cors.delete", |p| cors::Delete { project: p.id.clone(), id: p.origins[0] }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::delete_cors_origin(m, s, &p.id, p.origins[0]).await })),

        stored("token.list", |p| tokens::List { project: p.id.clone(), after: None, limit: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::robot_page(m, s, &p.id, None, std::num::NonZeroU8::MAX).await.map(drop) })),
        stored("token.create", |p| tokens::Create::new(p.id.clone(), "ci", vec![], None).target(),
            |m, s, p| Box::pin(async move { ManageCatalog::create_robot(m, s, &p.id, robot_draft()).await.map(drop) })),
        stored("token.delete", |p| tokens::Delete { project: p.id.clone(), robot: robot() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::lock_robot(m, s, &p.id, &robot()).await?; ManageCatalog::delete_robot(m, s, &p.id, &robot()).await.map(drop) })),
        tenant("role.list", |p| tokens::RoleList { project: p.id.clone() }.target()),

        stored("member.list", |p| members::List { project: p.id.clone(), after: None, limit: None }.target(),
            |m,s,p| Box::pin(async move { ManageCatalog::member_page(m,s,&p.id,None,std::num::NonZeroU8::MAX).await.map(drop) })),
        stored("member.set_role", |p| members::SetRole { project: p.id.clone(), user: user(), role: "viewer".into() }.target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::lock_member(m, s, &p.id, &user()).await?;
                ManageCatalog::lock_role_holders(m, s, &p.id, "administrator").await?;
                ManageCatalog::set_member_role(m, s, (&p.id, &user()), "viewer").await.map(drop)
            })),
        stored("member.add", |p| members::Add { project: p.id.clone(), user: user(), role: "viewer".into() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::add_member(m, s, (&p.id, &user()), "viewer").await.map(drop) })),
        stored("member.remove", |p| members::Remove { project: p.id.clone(), user: user() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::remove_member(m, s, &p.id, &user()).await.map(drop) })),
        stored("invite.create", |p| invites::Create::new(p.id.clone(), "new@example.test", "viewer").target(),
            |m, s, p| Box::pin(async move { ManageCatalog::issue_invitation(m, s, draft(p)).await.map(drop) })),
        stored("invite.list", |p| invites::List { project: p.id.clone(), after: None, limit: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::invitation_page(m, s, &p.id, None, std::num::NonZeroU8::MAX).await.map(drop) })),
        stored("invite.reissue", |p| invites::Reissue { project: p.id.clone(), invite: invite() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::reissue_invitation(m, s, (&p.id, &invite()), (AuditActorKind::User, "a"), &[7; 32], VALID_FOR).await.map(drop) })),
        stored("invite.revoke", |p| invites::Revoke { project: p.id.clone(), invite: invite() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::revoke_invitation(m, s, &p.id, &invite()).await.map(drop) })),
        stored("access_request.list", |p| requests::List { project: p.id.clone(), after: None, limit: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::access_request_page(m, s, &p.id, None, std::num::NonZeroU8::MAX).await.map(drop) })),
        stored("access_request.approve", |p| requests::Approve { project: p.id.clone(), request: request(), role: None }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::lock_member(m, s, &p.id, &"u1".parse().unwrap()).await.map(drop) })),
        stored("access_request.decline", |p| requests::Decline { project: p.id.clone(), request: request() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::close_access_request(m, s, (&p.id, &request()), AccessRequestStatus::Declined, "a").await.map(drop) })),

        stored("graphql.list", |p| graphql::List { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::graphql_apis(m, s, &p.id).await.map(drop) })),
        stored("graphql.validate", |p| graphql::Validate { project: p.id.clone(), dataset: p.apis[0].0.clone(), tag: p.apis[0].1.clone(), schema: spec() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::graphql_api(m, s, &api_scope(p), &p.apis[0].1).await.map(drop) })),
        stored("graphql.deploy", |p| graphql::Deploy { project: p.id.clone(), dataset: p.apis[0].0.clone(), tag: p.apis[0].1.clone(), enable_playground: false, schema: spec() }.target(),
            |m, s, p| Box::pin(async move {
                let spec = RawValue::from_string("{\"x\":1}".to_owned()).unwrap();
                ManageCatalog::deploy_graphql_api(m, s, &api_scope(p), &p.apis[0].1, "gen3", true, &spec).await.map(drop)
            })),
        stored("graphql.undeploy", |p| graphql::Undeploy { project: p.id.clone(), dataset: p.apis[0].0.clone(), tag: p.apis[0].1.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::undeploy_graphql_api(m, s, &api_scope(p), &p.apis[0].1).await })),

        stored("hook.list", |p| hooks::List { project: p.id.clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::webhooks(m, s, &p.id).await.map(drop) })),
        stored("hook.get", |p| hooks::Get { project: p.id.clone(), hook: p.hooks[0].clone() }.target(),
            |m, s, p| Box::pin(async move { ManageCatalog::webhook(m, s, &p.id, &p.hooks[0]).await.map(drop) })),
        stored("hook.create", |p| hook_create(p).target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::create_webhook(m, s, &p.id, &"fresh".parse().unwrap(), hook_settings(), "a").await.map(drop)
            })),
        stored("hook.update", |p| hook_update(p).target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::lock_webhook(m, s, &p.id, &p.hooks[0]).await?;
                ManageCatalog::update_webhook(m, s, &p.id, &p.hooks[0], hook_settings()).await.map(drop)
            })),
        stored("hook.delete", |p| hooks::Delete { project: p.id.clone(), hook: p.hooks[0].clone() }.target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::lock_webhook(m, s, &p.id, &p.hooks[0]).await?;
                ManageCatalog::delete_webhook(m, s, &p.id, &p.hooks[0]).await.map(drop)
            })),
        stored("hook.messages", |p| hooks::Messages { project: p.id.clone(), hook: p.hooks[0].clone(), offset: None, limit: None }.target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::webhook_messages(m, s, &p.id, &p.hooks[0], LogPage { offset: 0, limit: 25 }).await.map(drop)
            })),
        stored("hook.attempts", |p| hooks::Attempts { project: p.id.clone(), hook: p.hooks[0].clone(), message: None, state: None, offset: None, limit: None }.target(),
            |m, s, p| Box::pin(async move {
                ManageCatalog::webhook_attempts(m, s, &p.id, &p.hooks[0], AttemptFilter::Hook, LogPage { offset: 0, limit: 25 }).await.map(drop)
            })),
        tenant("hook.attempt", |p| hooks::Attempt { project: p.id.clone(), attempt: "a1".to_owned() }.target()),
    ];
    all.extend(super::instance_cases::cases());
    all.extend(super::content_cases::cases());
    all
}

/// The dataset of `project`'s first GraphQL API.
fn api_scope(project: &Project) -> DatasetScope {
    DatasetScope {
        project: project.id.clone(),
        dataset: project.apis[0].0.clone(),
    }
}
