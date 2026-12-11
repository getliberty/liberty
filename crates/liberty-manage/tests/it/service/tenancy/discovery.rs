//! Discovery requires current project permissions even for visible targets.

use liberty_manage::{Error, Mode, Outcome, ProjectRole, Requirement, projects};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, console, mcp, organization_admin, project_member, robot};

#[sqlx::test(migrations = false)]
async fn direct_choices_reject_native_credentials(pool: PgPoolOptions, connect: PgConnectOptions) {
    let member = project_member("p1", &[ProjectRole::Viewer]);
    let lake = Lake::new(pool, connect, &[("reader", member)]).await;
    let service = lake.service();
    let user = liberty_manage::Principal::User("reader".parse().unwrap());
    for principal in [user, robot("reader")] {
        let reply = service
            .run_named(
                &mcp(&principal),
                "project.choices",
                json!({}),
                Mode::Apply,
                None,
            )
            .await;
        assert!(matches!(reply, Err(Error::NotOffered { .. })), "{reply:?}");
    }
}

/// Discovery is limited to safe summaries within the caller's project.
#[sqlx::test(migrations = false)]
async fn discovery_returns_only_authorized_summaries(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let member = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", member)]).await;
    let service = lake.service();
    let ctx = mcp(&robot("admin"));
    let project = json!({
        "id": "p1",
        "displayName": "P1",
        "organizationId": "acme",
        "contentMcpPolicy": "drafts",
    });
    for (name, input, expected) in [
        ("org.list", json!({}), json!([])),
        ("project.list", json!({}), json!([project])),
        ("project.list", json!({"after":"p1","limit":1}), json!([])),
        (
            "dataset.list",
            json!({"project":"p1","after":"production","limit":1}),
            json!([]),
        ),
        ("project.get", json!({"project":"p1"}), project),
        (
            "schema.list",
            json!({"project":"p1","dataset":"production"}),
            json!([]),
        ),
        (
            "schema.get",
            json!({"project":"p1","dataset":"production","id":"_.schemas.default"}),
            json!(null),
        ),
        (
            "dataset.list",
            json!({"project":"p1"}),
            json!([{"name":"production","aclMode":"public","description":null}]),
        ),
    ] {
        let result = service
            .run_named(&ctx, name, input, Mode::Apply, None)
            .await;
        assert_eq!(result.unwrap(), Outcome::Applied(expected), "{name}");
    }
    assert_eq!(lake.log().await.committed, []);
}

#[sqlx::test(migrations = false)]
async fn visibility_alone_does_not_grant_discovery(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(
        pool,
        connect,
        &[
            ("visible", project_member("p1", &[])),
            ("org", organization_admin("acme")),
        ],
    )
    .await;
    let service = lake.service();
    let visible = mcp(&robot("visible"));
    let listed = service
        .run(&visible, projects::List::default(), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(listed, Outcome::Applied(vec![]));
    for (name, ctx) in [
        ("member.list", mcp(&robot("visible"))),
        ("project.get", visible),
        ("dataset.list", mcp(&robot("org"))),
    ] {
        let result = service
            .run_named(&ctx, name, json!({"project":"p1"}), Mode::Apply, None)
            .await;
        assert!(
            matches!(result, Err(Error::Forbidden { .. })),
            "{name}: {result:?}"
        );
    }
    assert_eq!(lake.log().await.denied.len(), 3);
}

#[sqlx::test(migrations = false)]
async fn schema_access_needs_direct_project_permission(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use ProjectRole::{Administrator, Contributor, Developer, Editor, Viewer};
    let mut member = project_member("p1", &[Developer, Editor, Contributor, Viewer]);
    member
        .projects
        .extend(project_member("p2", &[Administrator]).projects);
    member.instance_admin = true;
    let lake = Lake::new(
        pool,
        connect,
        &[("member", member), ("org", organization_admin("acme"))],
    )
    .await;
    let service = lake.service();
    for caller in ["member", "org"] {
        let ctx = mcp(&robot(caller));
        for (name, input) in [
            (
                "schema.list",
                json!({"project":"p1","dataset":"production"}),
            ),
            (
                "schema.get",
                json!({"project":"p1","dataset":"production","id":"_.schemas.default"}),
            ),
        ] {
            let result = service
                .run_named(&ctx, name, input, Mode::Apply, None)
                .await;
            assert!(
                matches!(
                    result,
                    Err(Error::Forbidden {
                        missing: Requirement::ProjectPermission(
                            liberty_auth::ProjectPermission::ManageSchemas
                        )
                    })
                ),
                "{caller} {name} {result:?}"
            );
        }
    }
}

#[sqlx::test(migrations = false)]
async fn member_pages_are_project_scoped_and_exclude_account_details(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let member = project_member("p1", &[ProjectRole::Viewer]);
    let lake = Lake::new(pool.clone(), connect.clone(), &[("reader", member)]).await;
    seed_members(pool, connect).await;
    let service = lake.service();
    let ctx = mcp(&robot("reader"));
    for (input, expected) in [
        (
            json!({"project":"p1"}),
            json!([{"userId":"alice","roleName":"editor"},{"userId":"carol","roleName":"developer"}]),
        ),
        (
            json!({"project":"p1","limit":1}),
            json!([{"userId":"alice","roleName":"editor"}]),
        ),
        (
            json!({"project":"p1","limit":1,"after":"alice"}),
            json!([{"userId":"carol","roleName":"developer"}]),
        ),
        (json!({"project":"p1","after":"carol"}), json!([])),
    ] {
        let page = service
            .run_named(&ctx, "member.list", input, Mode::Apply, None)
            .await
            .unwrap();
        assert_eq!(page, Outcome::Applied(expected));
    }
    assert_eq!(lake.log().await.committed, []);
}

#[sqlx::test(migrations = false)]
async fn console_roster_names_are_scoped_and_email_requires_member_management(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let reader = liberty_manage::Principal::User("alice".parse().unwrap());
    let manager = liberty_manage::Principal::User("carol".parse().unwrap());
    let principals = [
        (reader.clone(), project_member("p1", &[ProjectRole::Viewer])),
        (
            manager.clone(),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
    ];
    let lake = Lake::with_principals(pool.clone(), connect.clone(), &principals).await;
    seed_members(pool, connect).await;
    let service = lake.service();
    let mut row = json!({"userId":"alice","roleName":"editor","name":"alice"});
    for caller in [&reader, &manager] {
        let page = service
            .run_named(
                &console(caller),
                "member.list",
                json!({"project": "p1", "limit": 1}),
                Mode::Apply,
                None,
            )
            .await
            .unwrap();
        if caller == &manager {
            row["email"] = json!("alice@example.test");
        }
        assert_eq!(page, Outcome::Applied(json!([row])));
    }
}

async fn seed_members(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store =
        liberty_store::Store::from_pool(pool.connect_lazy_with(connect), crate::fake::OPTIONS)
            .unwrap();
    let access = store.access();
    for (name, project, role) in [
        ("carol", "p1", "developer"),
        ("alice", "p1", "editor"),
        ("bob", "r1", "administrator"),
    ] {
        let id = name.parse().unwrap();
        access
            .users()
            .create(liberty_store::NewUser {
                id: &id,
                email: &format!("{name}@example.test"),
                name,
                password_hash: None,
            })
            .await
            .unwrap();
        access
            .memberships()
            .upsert(&project.parse().unwrap(), &id, role)
            .await
            .unwrap();
    }
    access
        .memberships()
        .upsert(&"p2".parse().unwrap(), &"alice".parse().unwrap(), "viewer")
        .await
        .unwrap();
}
