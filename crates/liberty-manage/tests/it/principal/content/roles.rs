//! `role.list`: the built-in role labels of a project, and which a token
//! may hold, for direct members only.

use liberty_core::ManagementLimits;
use liberty_manage::{
    CallContext, ClientKey, Error, Missing::Target, Mode, Outcome, Principal, RequestId, Service,
    TargetLevel::Project,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{add_posts_role, organization_admin, store};

/// Only a direct project role supplies the role read grant. The list
/// carries exactly the seeded names and titles, even with custom grants,
/// and marks the token roles (`token.create`) that the console offers.
#[sqlx::test(migrations = false)]
async fn project_role_list_is_scoped_and_excludes_custom_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let service = Service::for_store(&store, ManagementLimits::DEFAULT).unwrap();
    let admin = organization_admin(&store).await;
    let Principal::User(user) = admin.principal() else {
        panic!("expected user")
    };
    let list = async |project: &str, mode| {
        let ctx = CallContext::http(admin.clone(), RequestId::new(), ClientKey::LOCAL);
        service
            .run_named(&ctx, "role.list", json!({"project":project}), mode, None)
            .await
    };
    let first = "p1".parse().unwrap();
    add_posts_role(&store, &first).await;
    let access = store.access();
    let members = access.memberships();
    members.upsert(&first, user, "viewer").await.unwrap();
    let rows = access.roles().list_for_project(&first).await.unwrap();
    assert!(rows.iter().any(|role| !role.builtin));
    let expected: Vec<_> = rows
        .into_iter()
        .filter(|role| role.builtin)
        .map(|role| {
            let token = matches!(role.name.as_str(), "administrator" | "editor" | "viewer");
            json!({"name": role.name, "title": role.title, "appliesToRobots": token})
        })
        .collect();
    assert_eq!(expected.len(), liberty_auth::builtin_role_names().len());
    for mode in [Mode::Apply, Mode::DryRun] {
        assert_eq!(
            list("p1", mode).await.unwrap(),
            Outcome::Applied(json!(expected))
        );
    }
    assert!(matches!(
        list("p2", Mode::Apply).await,
        Err(Error::Forbidden { .. })
    ));
    for project in ["r1", "nosuch"] {
        assert!(matches!(
            list(project, Mode::Apply).await,
            Err(Error::NotFound(Target(Project)))
        ));
    }
    assert!(members.remove(&first, user).await.unwrap());
    members.upsert(&first, user, "posts-only").await.unwrap();
    assert!(matches!(
        list("p1", Mode::Apply).await,
        Err(Error::Forbidden { .. })
    ));
}
