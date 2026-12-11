//! A project content identity requires a live direct membership. Management
//! authority alone cannot grant or upgrade it.

mod roles;
mod schemas;

use liberty_auth::{AuthError, Credentials, Identity, TOKEN_USER_PREFIX};
use liberty_core::{AuthLimits, ProjectId, Timestamp};
use liberty_manage::{Authenticated, Principal, PrincipalResolver};
use liberty_store::{NewRole, PrincipalKind, ResolvedPrincipal, RobotResourceKind, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::org_admin::{admin_robot, seed_user_session};
use crate::fake::{Lake, OPTIONS};

async fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    Lake::new(pool.clone(), connect.clone(), &[]).await;
    Store::from_pool(pool.connect_lazy_with(connect.clone()), OPTIONS).unwrap()
}

async fn authenticate(store: &Store, token: &str) -> Authenticated {
    PrincipalResolver::for_store(store.clone(), &AuthLimits::DEFAULT)
        .authenticate(&Credentials::Bearer(token.to_owned()))
        .await
        .unwrap()
}

async fn identity(store: &Store, caller: &Authenticated, project: &ProjectId) -> Identity {
    caller
        .project_identity(store, project)
        .await
        .unwrap()
        .unwrap()
        .into_identity_for(project)
        .unwrap()
}

async fn assert_absent(store: &Store, caller: &Authenticated, project: &ProjectId) {
    assert!(
        caller
            .project_identity(store, project)
            .await
            .unwrap()
            .is_none()
    );
}

async fn organization_admin(store: &Store) -> Authenticated {
    let token = "content-user-session";
    let acme = "acme".parse().unwrap();
    seed_user_session(
        store,
        &acme,
        "alice",
        "alice@acme.test",
        "administrator",
        token,
        Timestamp::from_micros(4_000_000_000_000_000).unwrap(),
    )
    .await;
    authenticate(store, token).await
}

async fn human_admin(store: &Store) -> Authenticated {
    let caller = organization_admin(store).await;
    store
        .access()
        .instance_admins()
        .grant(PrincipalKind::User, caller.principal().id(), "operator")
        .await
        .unwrap();
    caller
}

async fn add_posts_role(store: &Store, project: &ProjectId) {
    store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project,
            name: "posts-only",
            title: "Posts",
            description: "",
            grants_json: r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
        })
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn direct_user_roles_are_current_and_project_bound(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let caller = human_admin(&store).await;
    let Principal::User(user) = caller.principal() else {
        panic!("expected user")
    };
    let first = "p1".parse().unwrap();
    let second = "p2".parse().unwrap();
    assert_absent(&store, &caller, &first).await;

    add_posts_role(&store, &first).await;
    let access = store.access();
    let members = access.memberships();
    members.upsert(&first, user, "posts-only").await.unwrap();
    members.upsert(&second, user, "editor").await.unwrap();
    let alice = identity(&store, &caller, &first).await;
    assert_eq!(alice.user_id(), Some("alice"));
    assert_eq!(alice.role_name().unwrap().as_str(), "posts-only");
    assert!(!alice.is_administrator());
    assert_eq!(
        identity(&store, &caller, &second)
            .await
            .role_name()
            .unwrap()
            .as_str(),
        "editor"
    );

    let proof = caller
        .project_identity(&store, &first)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        proof.into_identity_for(&second),
        Err(AuthError::SessionNotFound)
    ));
    assert!(members.remove(&first, user).await.unwrap());
    assert_absent(&store, &caller, &first).await;
    access.users().disable(user).await.unwrap();
    assert_absent(&store, &caller, &second).await;
}

#[sqlx::test(migrations = false)]
async fn robot_uses_only_direct_roles_and_rechecks_expiry(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let token = admin_robot(&store, &"acme".parse().unwrap()).await;
    let caller = authenticate(&store, token).await;
    let Principal::Robot(robot) = caller.principal() else {
        panic!("expected robot")
    };
    let project: ProjectId = "p1".parse().unwrap();
    assert_absent(&store, &caller, &project).await;
    let access = store.access();
    let members = access.robot_memberships();
    let set_roles = async |roles: &[&str]| {
        members
            .upsert(robot, RobotResourceKind::Project, project.as_str(), roles)
            .await
            .unwrap();
    };
    set_roles(&["viewer", "contributor"]).await;
    let direct = identity(&store, &caller, &project).await;
    let user_id = format!("{TOKEN_USER_PREFIX}{}", robot.as_str());
    assert_eq!(direct.user_id(), Some(user_id.as_str()));
    assert_eq!(direct.role_name().unwrap().as_str(), "contributor");
    assert!(!direct.is_administrator());
    set_roles(&["custom-read"]).await;
    assert_eq!(
        identity(&store, &caller, &project)
            .await
            .role_name()
            .unwrap()
            .as_str(),
        "custom-read"
    );

    set_roles(&["viewer", "bad.role"]).await;
    assert!(matches!(
        caller.project_identity(&store, &project).await,
        Err(AuthError::Lookup(_))
    ));

    set_roles(&["viewer"]).await;
    let raw = sqlx::PgPool::connect_with(connect).await.unwrap();
    // The database and application clocks can differ. Set a precise expiry
    // and prove both sides of the comparison using the store's explicit time.
    let before = Timestamp::from_micros(0).unwrap();
    let expiry = Timestamp::from_micros(1).unwrap();
    sqlx::query("UPDATE public.robots SET expires_at = $2 WHERE robot_id = $1")
        .bind(robot.as_str())
        .bind(expiry.to_offset_date_time())
        .execute(&raw)
        .await
        .unwrap();
    let lookup =
        |now| access.direct_project_member(ResolvedPrincipal::Robot(robot.clone()), &project, now);
    assert!(lookup(before).await.unwrap().is_some());
    assert!(lookup(expiry).await.unwrap().is_none());
    assert_absent(&store, &caller, &project).await;
}

#[sqlx::test(migrations = false)]
async fn robot_management_roles_respect_the_project_token_ceiling(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_manage::ProjectRole::{Administrator, Contributor, Editor, Viewer};
    use liberty_manage::{MembershipSource, StoreMembershipSource};

    let store = store(pool, &connect).await;
    let token = admin_robot(&store, &"acme".parse().unwrap()).await;
    let caller = authenticate(&store, token).await;
    let Principal::Robot(robot) = caller.principal() else {
        panic!("expected robot")
    };
    let resolver = PrincipalResolver::for_store(store.clone(), &AuthLimits::DEFAULT);
    let credential = Credentials::Bearer(token.to_owned());
    let source = StoreMembershipSource::new(store.clone());
    for (roles, expected) in [
        (vec!["developer"], vec![Editor]),
        (vec!["custom-read"], vec![]),
        (vec!["contributor"], vec![Contributor]),
        (vec!["viewer"], vec![Viewer]),
        (vec!["editor"], vec![Editor]),
        (vec!["administrator"], vec![Administrator]),
        (vec!["custom-read", "developer"], vec![Editor]),
    ] {
        store
            .access()
            .robot_memberships()
            .upsert(robot, RobotResourceKind::Project, "p1", &roles)
            .await
            .unwrap();
        let direct = source.memberships(caller.principal()).await.unwrap();
        let resolved = resolver.resolve(&credential).await.unwrap();
        assert_eq!(&direct, resolved.memberships(), "{roles:?}");
        let projects = &resolved.memberships().projects;
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].roles, expected, "{roles:?}");
    }
}
