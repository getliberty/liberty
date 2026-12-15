//! Integration tests for `liberty role set` against PostgreSQL.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cli::harness::{prepare, run, run_with_input, url_of};

#[sqlx::test(migrations = false)]
async fn role_set_persists_custom_role_from_inline_and_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);

    let set_inline = run(
        &url,
        &[
            "role",
            "set",
            "--project",
            "p1",
            "--name",
            "reviewer",
            "--title",
            "Reviewer",
            "--grants",
            r#"[{"filter":"_type == \"article\"","permissions":["read","history"]}]"#,
        ],
    );
    assert!(set_inline.status.success(), "{set_inline:?}");

    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        file.path(),
        r#"[{"filter":"_type == \"article\" && author._ref == $identity","permissions":["read","update"]}]"#,
    )
    .unwrap();
    let set_file = run(
        &url,
        &[
            "role",
            "set",
            "--project",
            "p1",
            "--name",
            "reviewer",
            "--title",
            "Article Reviewer",
            "--grants-file",
            file.path().to_str().unwrap(),
        ],
    );
    assert!(set_file.status.success(), "{set_file:?}");

    let db = pool.connect_with(connect).await.unwrap();
    let (title, grants, builtin): (String, String, bool) = sqlx::query_as(
        "SELECT title, grants, builtin FROM public.roles WHERE project_id = 'p1' AND role_name = 'reviewer'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(title, "Article Reviewer");
    assert!(!builtin);
    let parsed: serde_json::Value = serde_json::from_str(&grants).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!([{
            "filter": r#"_type == "article" && author._ref == $identity"#,
            "permissions": ["read", "update"]
        }])
    );
}

#[sqlx::test(migrations = false)]
async fn role_set_reads_grants_from_stdin(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);

    let payload = r#"[{"filter":"_type == \"article\" && author._ref == $identity","permissions":["read","history"]}]"#;
    let out = run_with_input(
        &url,
        &[
            "role",
            "set",
            "--project",
            "p1",
            "--name",
            "stdin_reviewer",
            "--title",
            "Stdin Reviewer",
            "--grants-file",
            "-",
        ],
        Some(payload),
    );
    assert!(out.status.success(), "{out:?}");

    let db = pool.connect_with(connect).await.unwrap();
    let (title, grants, builtin): (String, String, bool) = sqlx::query_as(
        "SELECT title, grants, builtin FROM public.roles WHERE project_id = 'p1' AND role_name = 'stdin_reviewer'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(title, "Stdin Reviewer");
    assert!(!builtin);
    let parsed: serde_json::Value = serde_json::from_str(&grants).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!([{
            "filter": r#"_type == "article" && author._ref == $identity"#,
            "permissions": ["read", "history"]
        }])
    );
}
