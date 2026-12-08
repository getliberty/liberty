//! Project-scoped batch role reads.

use liberty_store::{NewRole, RoleTitleBytes};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup_project;
use crate::fixture::store;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn roles_find_many_is_a_project_scoped_set(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts, &connect);
    let project = setup_project(&store, "local").await;
    let other = setup_project(&store, "foreign").await;
    let roles = store.access().roles();
    let role = NewRole {
        project: &project,
        name: "shared",
        title: "Local",
        description: "",
        grants_json: r#"[{"filter":"true","permissions":["read"]}]"#,
    };
    let local = roles.upsert_custom(role).await.unwrap();
    for name in ["shared", "foreign-only"] {
        roles
            .upsert_custom(NewRole {
                project: &other,
                name,
                title: "Other",
                grants_json: r#"[{"filter":"true","permissions":["update"]}]"#,
                ..role
            })
            .await
            .unwrap();
    }
    let builtin = roles.find(&project, "viewer").await.unwrap().unwrap();
    let found = roles
        .find_many(
            &project,
            &[
                "shared",
                "foreign-only",
                "viewer",
                "missing",
                "shared",
                "viewer",
            ],
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.contains(&local));
    assert!(found.contains(&builtin));
    for names in [&[][..], &["missing", "foreign-only"]] {
        assert_eq!(roles.find_many(&project, names).await.unwrap().len(), 0);
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn title_batch_is_project_scoped_and_all_or_nothing_in_utf8_bytes(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts, &connect);
    let first = setup_project(&store, "alpha").await;
    let second = setup_project(&store, "beta").await;
    let roles = store.access().roles();
    for (project, title) in [(&first, "é"), (&second, "🌍")] {
        roles
            .upsert_custom(NewRole {
                project,
                name: "shared",
                title,
                description: "",
                grants_json: "[]",
            })
            .await
            .unwrap();
    }
    let keys = [(&first, "shared"), (&second, "shared"), (&first, "missing")];
    let load = |bytes| roles.titles(keys.into(), RoleTitleBytes(bytes));
    let titles = load(6).await.unwrap().unwrap();
    assert_eq!(titles.get(&first, "shared"), Some("é"));
    assert_eq!(titles.get(&second, "shared"), Some("🌍"));
    assert_eq!(titles.get(&first, "missing"), None);
    assert!(load(5).await.unwrap().is_none());
    let missing = roles
        .titles([(&first, "missing")].into(), RoleTitleBytes(0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(missing.get(&first, "missing"), None);
}
