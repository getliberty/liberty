//! Per-document `create`, `update`, `delete`, selection read grants, and WP §10.3
//! `403` `mutationError` / `insufficientPermissionsError` tests on `/data/mutate`.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

#[sqlx::test]
async fn create_checks_create_on_after(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "article-creator",
        "Article Creator",
        r#"[{"filter":"_type == \"article\" && author == $identity","permissions":["read","create"]}]"#,
    )
    .await;
    let tok = env.session_for("u-creator", "article-creator").await;

    // Allowed create matching `_type` and `$identity`.
    let ok = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"create":{"_id":"art-1","_type":"article","author":"u-creator"}}]}),
        )
        .await;
    assert_eq!(ok.0, StatusCode::OK, "{}", ok.1);
    assert_eq!(env.doc_raw("d1", "art-1").await["_type"], json!("article"));

    // Denied: wrong `_type` and wrong `$identity`.
    for body in [
        json!({"mutations":[{"create":{"_id":"note-1","_type":"note","author":"u-creator"}}]}),
        json!({"mutations":[{"create":{"_id":"art-2","_type":"article","author":"u-other"}}]}),
        json!({"mutations":[{"createOrReplace":{"_id":"note-2","_type":"note"}}]}),
    ] {
        let (status, resp) = env.post(MUTATE_D1, Some(&tok), &body).await;
        assert_insufficient_permissions(status, &resp);
    }
    assert_eq!(env.doc_raw("d1", "note-1").await, Value::Null);
    assert_eq!(env.doc_raw("d1", "art-2").await, Value::Null);
    assert_eq!(env.doc_raw("d1", "note-2").await, Value::Null);
}

#[sqlx::test]
async fn update_checks_update_on_before_and_after(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"art-open","_type":"article","status":"open","title":"v1"}"#,
            r#"{"_id":"art-locked","_type":"article","status":"locked","title":"v1"}"#,
        ],
    )
    .await;
    env.create_role(
        "open-editor",
        "Open Editor",
        r#"[{"filter":"_type == \"article\" && status == \"open\"","permissions":["read","update"]}]"#,
    )
    .await;
    let tok = env.session_for("u-open", "open-editor").await;

    // Staying inside the granted filter succeeds.
    let ok = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"patch":{"id":"art-open","set":{"title":"v2"}}}]}),
        )
        .await;
    assert_eq!(ok.0, StatusCode::OK, "{}", ok.1);
    assert_eq!(env.doc_raw("d1", "art-open").await["title"], json!("v2"));

    // Moving a document OUT of the granted filter (`open` -> `locked`) is DENIED.
    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"patch":{"id":"art-open","set":{"status":"locked"}}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(env.doc_raw("d1", "art-open").await["status"], json!("open"));

    // Moving a document INTO the granted filter (`locked` -> `open`) is DENIED (`before` fails).
    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"patch":{"id":"art-locked","set":{"status":"open"}}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(
        env.doc_raw("d1", "art-locked").await["status"],
        json!("locked")
    );
}

#[sqlx::test]
async fn delete_checks_update_on_before(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"art-1","_type":"article"}"#,
            r#"{"_id":"sec-1","_type":"secret"}"#,
        ],
    )
    .await;
    env.create_role(
        "article-updater",
        "Article Updater",
        r#"[{"filter":"_type == \"article\"","permissions":["read","update"]}]"#,
    )
    .await;
    let tok = env.session_for("u-del", "article-updater").await;

    // Deleting a non-granted document fails 403 and leaves it intact.
    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"delete":{"id":"sec-1"}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(env.doc_raw("d1", "sec-1").await["_type"], json!("secret"));

    // Deleting a granted document succeeds.
    let ok = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"delete":{"id":"art-1"}}]}),
        )
        .await;
    assert_eq!(ok.0, StatusCode::OK, "{}", ok.1);
    assert_eq!(env.doc_raw("d1", "art-1").await, Value::Null);
}

#[sqlx::test]
async fn update_only_caller_may_patch_without_create(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env =
        WriteGrantEnv::new(pool, &connect, &[r#"{"_id":"doc-1","_type":"post","n":1}"#]).await;
    env.create_role(
        "patch-only",
        "Patch Only",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read","update"]}]"#,
    )
    .await;
    let tok = env.session_for("u-patch", "patch-only").await;

    // Patch succeeds without `create` permission (legacy gate is gone).
    let ok = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"patch":{"id":"doc-1","set":{"n":2}}}]}),
        )
        .await;
    assert_eq!(ok.0, StatusCode::OK, "{}", ok.1);
    assert_eq!(env.doc_raw("d1", "doc-1").await["n"], json!(2));

    // Create is still denied 403.
    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"create":{"_id":"doc-2","_type":"post"}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(env.doc_raw("d1", "doc-2").await, Value::Null);
}

#[sqlx::test]
async fn selection_reads_only_granted_documents(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"pub-1","_type":"public","tag":"old"}"#,
            r#"{"_id":"sec-1","_type":"secret","tag":"old"}"#,
        ],
    )
    .await;
    // Role can read only `public`, even though its update filter is broad;
    // query selections must only see documents allowed by `read`.
    env.create_role(
        "scoped-selector",
        "Scoped Selector",
        r#"[{"filter":"_type == \"public\"","permissions":["read","update"]}]"#,
    )
    .await;
    let tok = env.session_for("u-sel", "scoped-selector").await;

    // Patch-by-query `*[]` selects only `pub-1`; `sec-1` is invisible & untouched.
    let (status, body) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"patch":{"query":"*[]","set":{"tag":"new"}}}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.doc_raw("d1", "pub-1").await["tag"], json!("new"));
    assert_eq!(env.doc_raw("d1", "sec-1").await["tag"], json!("old"));

    // Delete-by-query `*[]` deletes only `pub-1`; `sec-1` remains intact.
    let (status, body) = env
        .post(
            MUTATE_D1,
            Some(&tok),
            &json!({"mutations":[{"delete":{"query":"*[]"}}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.doc_raw("d1", "pub-1").await, Value::Null);
    assert_eq!(env.doc_raw("d1", "sec-1").await["tag"], json!("old"));
}

#[sqlx::test]
async fn denied_write_is_403_mutation_error_insufficient_permissions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[r#"{"_id":"doc-1","_type":"post"}"#]).await;
    let viewer = env.session_for("u-view", "viewer").await;

    let (status, body) = env
        .post(
            MUTATE_D1,
            Some(&viewer),
            &json!({"mutations":[{"create":{"_id":"doc-2","_type":"post"}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &body);
}

#[sqlx::test]
async fn contributor_asset_create_grants_do_not_allow_updates_or_deletes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"image1","_type":"sanity.imageAsset"}"#,
            r#"{"_id":"file1","_type":"sanity.fileAsset"}"#,
            r#"{"_id":"post1","_type":"post"}"#,
        ],
    )
    .await;
    let contributor = env.session_for("u-contrib", "contributor").await;
    for id in ["image1", "file1", "post1"] {
        let before = env.doc_raw("d1", id).await;
        for mutation in [
            json!({"patch":{"id":id,"set":{"title":"Edited"}}}),
            json!({"delete":{"id":id}}),
            json!({"createOrReplace":{"_id":id,"_type":before["_type"],"title":"Replaced"}}),
        ] {
            let body = json!({"mutations":[mutation]});
            let (status, response) = env.post(MUTATE_D1, Some(&contributor), &body).await;
            assert_insufficient_permissions(status, &response);
        }
        assert_eq!(env.doc_raw("d1", id).await, before);
    }
}
