//! PostgreSQL integration tests for `Store::access().roles()` (`public.roles`,
//! M5 Task G1). Human review: grants, concurrency.

mod batch;

use liberty_core::ProjectId;
use liberty_store::{
    NewProject, NewRole, StoreError, StoredGrant, decode_stored_grants, encode_stored_grants,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::store;

async fn setup_project(store: &liberty_store::Store, id: &str) -> ProjectId {
    let project: ProjectId = id.parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            project.clone(),
            "Roles Test",
        ))
        .await
        .unwrap();
    project
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn roles_list_find_and_upsert_custom(pool_opts: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool_opts, &connect);
    let project = setup_project(&store, "rolesp1").await;
    let roles = store.access().roles();

    let initial = roles.list_for_project(&project).await.unwrap();
    let names: Vec<_> = initial.iter().map(|role| role.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "administrator",
            "contributor",
            "developer",
            "editor",
            "viewer"
        ]
    );
    assert!(initial.iter().all(|role| role.builtin));

    let grants = vec![StoredGrant {
        filter: r#"_type == "article" && author._ref == $identity"#.to_owned(),
        permissions: vec!["read".to_owned(), "update".to_owned()],
    }];
    let grants_json = encode_stored_grants(&grants).unwrap();
    let created = roles
        .upsert_custom(NewRole {
            project: &project,
            name: "author-editor",
            title: "Author Editor",
            description: "Edits own articles",
            grants_json: &grants_json,
        })
        .await
        .unwrap();
    assert!(!created.builtin);
    assert_eq!(created.grants, grants);

    let updated_grants = vec![StoredGrant {
        filter: r#"_type == "article""#.to_owned(),
        permissions: vec!["read".to_owned(), "editHistory".to_owned()],
    }];
    let updated_json = encode_stored_grants(&updated_grants).unwrap();
    let updated = roles
        .upsert_custom(NewRole {
            project: &project,
            name: "author-editor",
            title: "Article Curator",
            description: "Curates articles",
            grants_json: &updated_json,
        })
        .await
        .unwrap();
    assert_eq!(updated.title, "Article Curator");
    assert_eq!(updated.grants, updated_grants);

    let found = roles
        .find(&project, "author-editor")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found, updated);
    assert_eq!(
        decode_stored_grants("roles.grants", &found.grants_json).unwrap(),
        updated_grants
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn roles_upsert_and_delete_refuse_builtin(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts, &connect);
    let project = setup_project(&store, "rolesp2").await;
    let roles = store.access().roles();

    let overwrite = roles
        .upsert_custom(NewRole {
            project: &project,
            name: "viewer",
            title: "Hijacked Viewer",
            description: "",
            grants_json: r#"[{"filter":"true","permissions":["read","create","update"]}]"#,
        })
        .await;
    assert!(
        matches!(overwrite, Err(StoreError::CannotModifyBuiltinRole { ref role_name }) if role_name == "viewer"),
        "{overwrite:?}"
    );

    let delete = roles.delete_custom(&project, "administrator").await;
    assert!(
        matches!(delete, Err(StoreError::CannotModifyBuiltinRole { ref role_name }) if role_name == "administrator"),
        "{delete:?}"
    );

    let still_viewer = roles.find(&project, "viewer").await.unwrap().unwrap();
    assert!(still_viewer.builtin);
    assert_eq!(still_viewer.title, "Viewer");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn roles_delete_custom_refuses_in_use_role_and_missing_role(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts.clone(), &connect);
    let project = setup_project(&store, "rolesp3").await;
    let roles = store.access().roles();

    let missing = roles.delete_custom(&project, "does-not-exist").await;
    assert!(
        matches!(missing, Err(StoreError::RoleNotFound { ref role_name }) if role_name == "does-not-exist"),
        "{missing:?}"
    );

    roles
        .upsert_custom(NewRole {
            project: &project,
            name: "reviewer",
            title: "Reviewer",
            description: "",
            grants_json: r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
        })
        .await
        .unwrap();

    // Assign a user to `reviewer` directly in Postgres so we test `delete_custom`
    // without depending on M5-A1's `Users`/`Memberships` implementations.
    let pool = pool_opts.connect_with(connect).await.unwrap();
    sqlx::query("INSERT INTO public.users (user_id, email, name) VALUES ('u-rev', 'rev@example.test', 'Rev')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.memberships (project_id, user_id, role_name) VALUES ($1, 'u-rev', 'reviewer')",
    )
    .bind(project.as_str())
    .execute(&pool)
    .await
    .unwrap();

    let refused = roles.delete_custom(&project, "reviewer").await;
    assert!(
        matches!(refused, Err(StoreError::RoleInUse { ref role_name }) if role_name == "reviewer"),
        "{refused:?}"
    );

    // Membership and role must both still exist (ON DELETE CASCADE was NOT triggered).
    let member_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.memberships WHERE project_id = $1 AND role_name = 'reviewer'",
    )
    .bind(project.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(member_count, 1);

    // Once the membership is removed, `delete_custom` succeeds cleanly.
    sqlx::query("DELETE FROM public.memberships WHERE project_id = $1 AND user_id = 'u-rev'")
        .bind(project.as_str())
        .execute(&pool)
        .await
        .unwrap();
    roles.delete_custom(&project, "reviewer").await.unwrap();
    assert!(roles.find(&project, "reviewer").await.unwrap().is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn roles_decode_rejects_malformed_stored_grants_json(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts.clone(), &connect);
    let project = setup_project(&store, "rolesp4").await;
    let pool = pool_opts.connect_with(connect).await.unwrap();

    // Bypass the Rust encoder to insert a syntactically valid JSON array whose
    // elements violate the `{filter, permissions}` schema.
    sqlx::query(
        "INSERT INTO public.roles (project_id, role_name, title, description, grants, builtin)
         VALUES ($1, 'corrupt', 'Corrupt', '', '[{\"bad\":1}]', false)",
    )
    .bind(project.as_str())
    .execute(&pool)
    .await
    .unwrap();

    let roles = store.access().roles();
    assert_eq!(
        roles.find_many(&project, &["viewer"]).await.unwrap().len(),
        1
    );
    for err in [
        roles.find(&project, "corrupt").await.unwrap_err(),
        roles
            .find_many(&project, &["viewer", "corrupt"])
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(
                err,
                StoreError::InvalidStoredValue {
                    column: "roles.grants",
                    ..
                }
            ),
            "{err:?}"
        );
    }
}
