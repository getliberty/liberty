//! End-to-end test proving an organization administrator (human session or
//! robot token) sees and is authorized on every project belonging to that
//! organization, and gets `NotFound` on projects in other organizations.

use liberty_manage::{
    ClientKey, Error, Missing::Target, Mode, PrincipalResolver, RequestId, Service,
    StoreMembershipSource, TargetLevel::Project, datasets, permissions, projects,
};
use std::sync::Arc;

use liberty_auth::{Credentials, token_sha256};
use liberty_core::{AuthLimits, ManagementLimits, OrganizationId, RobotId, Timestamp, UserId};
use liberty_store::{NewRobot, NewSession, NewUser, RobotResourceKind, Store};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::resolve::assert_projects;
use crate::fake::FakeWrite;

use crate::fake::OPTIONS;

pub(super) async fn seed_user_session(
    store: &Store,
    org: &OrganizationId,
    id: &str,
    email: &str,
    role: &str,
    token: &str,
    expires_at: Timestamp,
) {
    let user: UserId = id.parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &user,
            email,
            name: id,
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .organization_memberships()
        .upsert(org, &user, role)
        .await
        .unwrap();
    store
        .access()
        .sessions()
        .create(NewSession {
            user: &user,
            token_sha256: &token_sha256(token),
            expires_at,
        })
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn organization_admin_sees_all_org_projects(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), OPTIONS).unwrap();
    store.migrate().await.unwrap();
    let raw = PgPool::connect_with(connect).await.unwrap();

    sqlx::query(
        "INSERT INTO public.organizations (organization_id, name)
         VALUES ('acme', 'Acme'), ('rival', 'Rival')",
    )
    .execute(&raw)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('p1', 'acme', 'P1'), ('p2', 'acme', 'P2'), ('r1', 'rival', 'R1')",
    )
    .execute(&raw)
    .await
    .unwrap();

    let acme: OrganizationId = "acme".parse().unwrap();
    let future = Timestamp::from_micros(4_000_000_000_000_000).unwrap();
    let now = Timestamp::from_micros(2_000_000_000_000_000).unwrap();

    let alice_tok = "alice-session-token-0123456789abcdefghijklmnopqrstuvwxyz01234567";
    let bob_tok = "bob-session-token-0123456789abcdefghijklmnopqrstuvwxyz0123456789";
    seed_user_session(
        &store,
        &acme,
        "alice",
        "alice@acme.test",
        "administrator",
        alice_tok,
        future,
    )
    .await;
    seed_user_session(
        &store,
        &acme,
        "bob",
        "bob@acme.test",
        "member",
        bob_tok,
        future,
    )
    .await;

    let robot_tok = admin_robot(&store, &acme).await;
    let resolver = PrincipalResolver::for_store(store.clone(), &AuthLimits::DEFAULT)
        .with_wall_clock(move || now);
    let issuer = store.manage().scope_issuer().unwrap();
    let service = Service::new(
        store.manage().clone(),
        issuer,
        Arc::new(StoreMembershipSource::new(store.clone())),
        ManagementLimits::DEFAULT,
    );

    check_admins(&resolver, &service, alice_tok, robot_tok).await;
    check_memberships(&store, &resolver, &service, bob_tok).await;
}

pub(super) async fn admin_robot(store: &Store, acme: &OrganizationId) -> &'static str {
    let org_robot: RobotId = "rob-acme-admin".parse().unwrap();
    let robot_tok = "acme-admin-robot-token-0123456789abcdefghijklmnopqrstuvwxyz01234";
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &org_robot,
            label: "Acme Org Admin",
            token_sha256: &token_sha256(robot_tok),
            created_by: "alice",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: acme.as_str(),
        })
        .await
        .unwrap();
    store
        .access()
        .robot_memberships()
        .upsert(
            &org_robot,
            RobotResourceKind::Organization,
            acme.as_str(),
            &["administrator"],
        )
        .await
        .unwrap();

    robot_tok
}

fn summary(id: &str, organization: &str) -> projects::Summary {
    projects::Summary {
        id: id.parse().unwrap(),
        display_name: id.to_ascii_uppercase(),
        organization_id: organization.parse().unwrap(),
        content_mcp_policy: liberty_core::ContentMcpPolicy::Drafts,
    }
}

async fn check_admins(
    resolver: &PrincipalResolver,
    service: &Service,
    alice_tok: &str,
    robot_tok: &str,
) {
    for (label, tok) in [
        ("user org admin", alice_tok),
        ("robot org admin", robot_tok),
    ] {
        let resolved = resolver
            .resolve(&Credentials::Bearer(tok.to_owned()))
            .await
            .unwrap();
        let ctx = resolved.into_http_context(RequestId::new(), ClientKey::LOCAL);
        assert_projects(
            service,
            &ctx,
            &[summary("p1", "acme"), summary("p2", "acme")],
        )
        .await;
        let reply = service
            .run(&ctx, permissions::List {}, Mode::Apply, None)
            .await
            .unwrap();
        let liberty_manage::Outcome::Applied(grants) = reply else {
            panic!("expected grants")
        };
        assert_eq!(grants.organizations.len(), 1);
        assert!(!grants.organizations["acme"].contains_key("sanity.project"));
        assert_eq!(grants.projects.len(), 2);
        for id in ["p1", "p2"] {
            let held = &grants.projects[id];
            assert!(held.contains_key("sanity.project.members"));
            assert!(!held.contains_key("sanity.project.datasets"));
        }
        let foreign = service
            .run(&ctx, FakeWrite::on("r1"), Mode::Apply, None)
            .await;
        assert!(
            matches!(foreign, Err(Error::NotFound(Target(Project)))),
            "{label} on rival project: {foreign:?}"
        );
        let own = service
            .run(&ctx, FakeWrite::on("p2"), Mode::Apply, None)
            .await;
        assert!(
            matches!(own, Err(Error::Forbidden { .. })),
            "{label} must be admitted to acme project p2: {own:?}"
        );
    }
}

async fn check_memberships(
    store: &Store,
    resolver: &PrincipalResolver,
    service: &Service,
    bob_tok: &str,
) {
    let credentials = Credentials::Bearer(bob_tok.to_owned());
    let resolve = async || resolver.resolve(&credentials).await.unwrap();
    let bob_ctx = resolve()
        .await
        .into_http_context(RequestId::new(), ClientKey::LOCAL);
    assert_projects(service, &bob_ctx, &[]).await;

    let bob = "bob".parse().unwrap();
    for (project, role) in [("p1", "viewer"), ("r1", "administrator")] {
        store
            .access()
            .memberships()
            .upsert(&project.parse().unwrap(), &bob, role)
            .await
            .unwrap();
    }
    let caller = resolve().await;
    assert!(!caller.is_instance_admin());
    let ctx = caller
        .clone()
        .into_http_context(RequestId::new(), ClientKey::LOCAL);
    let expected = [summary("p1", "acme"), summary("r1", "rival")];
    assert_projects(service, &ctx, &expected).await;
    let mcp = caller.into_mcp_context(RequestId::new(), ClientKey::LOCAL);
    assert_projects(service, &mcp, &expected).await;

    assert_hidden_sibling(service, &ctx).await;
    assert_hidden_sibling(service, &mcp).await;
    // The administrator role in rival must never grant writes in acme.
    let write = service
        .run(&ctx, FakeWrite::on("p1"), Mode::Apply, None)
        .await;
    assert!(matches!(write, Err(Error::Forbidden { .. })), "{write:?}");

    let project = expected[1].id.clone();
    assert!(
        store
            .access()
            .memberships()
            .remove(&project, &bob)
            .await
            .unwrap()
    );
    let next = resolve()
        .await
        .into_mcp_context(RequestId::new(), ClientKey::LOCAL);
    assert_projects(service, &next, &expected[..1]).await;
    let revoked = service
        .run(&next, projects::Get { project }, Mode::Apply, None)
        .await;
    assert!(
        matches!(revoked, Err(Error::NotFound(Target(Project)))),
        "{revoked:?}"
    );
}

async fn assert_hidden_sibling(service: &Service, ctx: &liberty_manage::CallContext) {
    let project = "p2".parse().unwrap();
    let sibling = service
        .run(ctx, projects::Get { project }, Mode::Apply, None)
        .await;
    assert!(
        matches!(sibling, Err(Error::NotFound(Target(Project)))),
        "{sibling:?}"
    );
    let hidden = datasets::List {
        after: None,
        limit: None,
        project: "p2".parse().unwrap(),
    };
    let result = service.run(ctx, hidden, Mode::Apply, None).await;
    assert!(
        matches!(result, Err(Error::NotFound(Target(Project)))),
        "{result:?}"
    );
}
