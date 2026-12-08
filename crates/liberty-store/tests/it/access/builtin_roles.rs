//! Built-in role seeding (`0013_access.sql`): backfilled for pre-existing
//! projects and triggered on new projects created via `Catalog::upsert_project`
//! or `ManageCatalog::create_project`.

use liberty_core::ProjectId;
use liberty_store::{DEFAULT_ORGANIZATION, ManageCatalog, NewProject, NewRole, ScopeGrants};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

use crate::fixture::migrate_without_m5;
use crate::fixture::{draft, store};

/// Asserts that `project_id` has exactly the 5 built-in roles matching G1's
/// translation table, all with `builtin = true`.
async fn assert_builtin_roles(pool: &PgPool, project_id: &str) {
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT role_name, title, grants, builtin
         FROM public.roles
         WHERE project_id = $1
         ORDER BY role_name",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap();
    let expected: [(&str, &str, serde_json::Value); 5] = [
        (
            "administrator",
            "Administrator",
            serde_json::json!([{
                "filter": r#"_id in path("**")"#,
                "permissions": ["read", "create", "update", "history", "editHistory"]
            }]),
        ),
        (
            "contributor",
            "Contributor",
            serde_json::json!([
                {
                    "filter": r#"_id in path("**")"#,
                    "permissions": ["read", "history"]
                },
                {
                    "filter": r#"_id in path("drafts.**") || _id in path("versions.**")"#,
                    "permissions": ["create", "update"]
                },
                {"filter": r#"_type == "sanity.imageAsset""#, "permissions": ["create"]},
                {"filter": r#"_type == "sanity.fileAsset""#, "permissions": ["create"]}
            ]),
        ),
        (
            "developer",
            "Developer",
            serde_json::json!([{
                "filter": r#"_id in path("**")"#,
                "permissions": ["read", "create", "update", "history"]
            }]),
        ),
        (
            "editor",
            "Editor",
            serde_json::json!([{
                "filter": r#"_id in path("**")"#,
                "permissions": ["read", "create", "update", "history"]
            }]),
        ),
        (
            "viewer",
            "Viewer",
            serde_json::json!([{
                "filter": r#"_id in path("**")"#,
                "permissions": ["read", "history"]
            }]),
        ),
    ];
    assert_eq!(rows.len(), expected.len(), "project {project_id}: {rows:?}");
    for ((role_name, title, grants, builtin), (exp_name, exp_title, exp_grants)) in
        rows.into_iter().zip(expected)
    {
        assert_eq!(role_name, exp_name);
        assert_eq!(title, exp_title);
        assert!(builtin, "{role_name} must have builtin = true");
        let parsed: serde_json::Value = serde_json::from_str(&grants)
            .unwrap_or_else(|e| panic!("invalid JSON in {role_name}.grants: {e}"));
        assert_eq!(parsed, exp_grants, "role {role_name} grants mismatch");
    }
}

#[sqlx::test(migrations = false)]
async fn builtin_roles_seeded_for_every_project(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    migrate_without_m5(&mut conn).await;
    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('existing1', 'default', 'Existing')",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    assert_builtin_roles(&raw, "existing1").await;

    let store = store(pool_opts, &connect);
    let upserted: ProjectId = "upserted1".parse().unwrap();
    let project = NewProject::in_default_organization(upserted.clone(), "Upserted");
    store.catalog().upsert_project(&project).await.unwrap();
    store.catalog().upsert_project(&project).await.unwrap();
    assert_builtin_roles(&raw, upserted.as_str()).await;

    let issuer = store.manage().scope_issuer().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let managed =
        ManageCatalog::create_project(&mut tx, &scope, &draft(&DEFAULT_ORGANIZATION, "Managed"))
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_builtin_roles(&raw, managed.id.as_str()).await;
}

/// A custom role copied from the old contributor must keep those exact grants.
/// Only the built-in role changes when the seeded permissions are upgraded.
#[sqlx::test(migrations = false)]
async fn contributor_upgrade_preserves_custom_roles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    let migrations = sqlx::migrate!("./migrations");
    migrations.run_to(107, &mut conn).await.unwrap();
    let store = store(pool, &connect);
    let id: ProjectId = "upgraded".parse().unwrap();
    let project = NewProject::in_default_organization(id.clone(), "Upgraded");
    store.catalog().upsert_project(&project).await.unwrap();
    let roles = store.access().roles();
    let old = roles.find(&id, "contributor").await.unwrap().unwrap();
    let custom = roles
        .upsert_custom(NewRole {
            project: &id,
            name: "draft-author",
            title: "Draft Author",
            description: "Preserve draft-only access",
            grants_json: &old.grants_json,
        })
        .await
        .unwrap();
    migrations.run(&mut conn).await.unwrap();
    let upgraded = roles.find(&id, "contributor").await.unwrap().unwrap();
    assert_ne!(upgraded.grants, old.grants);
    assert_eq!(
        roles.find(&id, &custom.name).await.unwrap().as_ref(),
        Some(&custom)
    );

    let fresh: ProjectId = "fresh".parse().unwrap();
    let project = NewProject::in_default_organization(fresh.clone(), "Fresh");
    store.catalog().upsert_project(&project).await.unwrap();
    let seeded = roles.find(&fresh, "contributor").await.unwrap().unwrap();
    assert_eq!(upgraded.grants_json, seeded.grants_json);
}
