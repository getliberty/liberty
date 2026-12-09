//! Organization membership and project role precedence over Postgres.

use liberty_auth::{
    AuthError, Authenticator, Credentials, Role, TOKEN_USER_PREFIX, TokenAuthenticator,
    token_sha256,
};
use liberty_core::{AuthLimits, ProjectId, RobotId};
use liberty_store::{NewRobot, RobotResourceKind, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::store;

async fn create_org_robot(store: &Store, id: &str, secret: &str, org: &str, role: &str) -> RobotId {
    let robot_id: RobotId = id.parse().unwrap();
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot_id,
            label: id,
            token_sha256: &token_sha256(secret),
            created_by: "ops",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: org,
        })
        .await
        .unwrap();
    store
        .access()
        .robot_memberships()
        .upsert(&robot_id, RobotResourceKind::Organization, org, &[role])
        .await
        .unwrap();
    robot_id
}

async fn organization_store(pool: PgPoolOptions, connect: PgConnectOptions) -> Store {
    let (store, raw_pool, _p1) = store(pool, connect).await;
    sqlx::query(
        "INSERT INTO public.organizations (organization_id, name)
         VALUES ('acme', 'Acme'), ('rival', 'Rival')",
    )
    .execute(&raw_pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('a1', 'acme', 'A1'), ('a2', 'acme', 'A2'), ('r1', 'rival', 'R1')",
    )
    .execute(&raw_pool)
    .await
    .unwrap();

    store
}

/// An organization role gives a robot no project role: neither an
/// organization administrator's nor a member's robot authenticates on a
/// project of its organization (decision `2026-12-18-authorization-fixes`;
/// the management pipeline admits it alike).
#[sqlx::test]
async fn org_scoped_robot_authenticates_on_no_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = organization_store(pool, connect).await;
    let admin_secret = "org-admin-robot-token-0123456789abcdefghijklmnopqrstuvwxyz012345";
    create_org_robot(
        &store,
        "rob-org-admin",
        admin_secret,
        "acme",
        "administrator",
    )
    .await;
    let member_secret = "org-member-robot-token-0123456789abcdefghijklmnopqrstuvwxyz01234";
    create_org_robot(&store, "rob-org-member", member_secret, "acme", "member").await;

    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    for secret in [admin_secret, member_secret] {
        let bearer = Credentials::Bearer(secret.to_owned());
        for project in ["a1", "a2", "r1"] {
            let project: ProjectId = project.parse().unwrap();
            let refused = auth.authenticate(Some(&project), &bearer).await;
            assert!(
                matches!(refused, Err(AuthError::SessionNotFound)),
                "{project}: {refused:?}"
            );
        }
    }
}

/// A robot's direct project roles are its roles there, whatever its
/// organization role.
#[sqlx::test]
async fn org_admin_robot_keeps_its_direct_project_roles_over_postgres(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = organization_store(pool_opts, connect).await;
    let secret = "combined-org-admin-and-project-role-token-0123456789abcdef012345";
    let robot_id = create_org_robot(&store, "rob-combined", secret, "acme", "administrator").await;
    let rm = store.access().robot_memberships();
    rm.upsert(&robot_id, RobotResourceKind::Project, "a1", &["viewer"])
        .await
        .unwrap();
    rm.upsert(
        &robot_id,
        RobotResourceKind::Project,
        "a2",
        &["custom-role"],
    )
    .await
    .unwrap();

    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let bearer = Credentials::Bearer(secret.to_owned());
    for (proj, name) in [("a1", "viewer"), ("a2", "custom-role")] {
        let project: ProjectId = proj.parse().unwrap();
        let id = auth.authenticate(Some(&project), &bearer).await.unwrap();
        assert_eq!(id.role, Role::Viewer, "{proj}");
        assert_eq!(id.role_name().unwrap().as_str(), name, "{proj}");
        assert_eq!(
            id.user.as_ref().unwrap().id(),
            format!("{TOKEN_USER_PREFIX}{robot_id}")
        );
    }
}
