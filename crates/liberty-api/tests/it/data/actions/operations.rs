//! Each document and version action as Studio sends it, its answer and what it leaves stored.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{act, doc};
use crate::data::lake::{server, store};

const PUBLISHED: &str = r#"{"_id":"a","_type":"t","n":1}"#;
const DRAFT: &str = r#"{"_id":"drafts.a","_type":"t","n":2}"#;
const VERSION: &str = r#"{"_id":"versions.r1.a","_type":"t","n":3}"#;

/// Runs `actions` as `txn` and asserts the answer is `{transactionId}`.
async fn ok(server: &liberty_testkit::TestServer, txn: &str, actions: Value) {
    let (status, answer) = act(server, txn, actions).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"transactionId": txn}));
}

#[sqlx::test]
async fn create_writes_the_draft(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create = json!([{"actionType": "sanity.action.document.create", "publishedId": "a",
        "attributes": {"_id": "drafts.a", "_type": "t", "n": 1}, "ifExists": "fail"}]);
    ok(&server, "t1", create).await;
    let draft = doc(&server, "drafts.a").await;
    assert_eq!((&draft["n"], &draft["_rev"]), (&json!(1), &json!("t1")));
}

#[sqlx::test]
async fn edit_of_a_published_document_starts_its_draft(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED]).await).await;
    let edit = json!([{"actionType": "sanity.action.document.edit", "draftId": "drafts.a",
        "publishedId": "a", "patch": {"set": {"title": "T"}}}]);
    ok(&server, "t1", edit).await;
    let draft = doc(&server, "drafts.a").await;
    assert_eq!((&draft["n"], &draft["title"]), (&json!(1), &json!("T")));
    assert!(doc(&server, "a").await.get("title").is_none());
}

#[sqlx::test]
async fn publish_moves_the_draft(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED, DRAFT]).await).await;
    let publish = json!([{"actionType": "sanity.action.document.publish",
        "draftId": "drafts.a", "publishedId": "a"}]);
    ok(&server, "t1", publish).await;
    assert_eq!(doc(&server, "a").await["n"], 2);
    assert_eq!(doc(&server, "drafts.a").await, Value::Null);
}

#[sqlx::test]
async fn unpublish_moves_the_published_document_to_its_draft(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED]).await).await;
    let unpublish = json!([{"actionType": "sanity.action.document.unpublish",
        "draftId": "drafts.a", "publishedId": "a"}]);
    ok(&server, "t1", unpublish).await;
    assert_eq!(doc(&server, "a").await, Value::Null);
    assert_eq!(doc(&server, "drafts.a").await["n"], 1);
}

#[sqlx::test]
async fn delete_removes_the_listed_family(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED, DRAFT]).await).await;
    let delete = json!([{"actionType": "sanity.action.document.delete", "publishedId": "a",
        "includeDrafts": ["drafts.a"]}]);
    ok(&server, "t1", delete).await;
    assert_eq!(doc(&server, "a").await, Value::Null);
    assert_eq!(doc(&server, "drafts.a").await, Value::Null);
}

#[sqlx::test]
async fn discard_deletes_the_draft(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED, DRAFT]).await).await;
    let discard = json!([{"actionType": "sanity.action.document.discard", "draftId": "drafts.a"}]);
    ok(&server, "t1", discard).await;
    assert_eq!(doc(&server, "drafts.a").await, Value::Null);
    assert_eq!(doc(&server, "a").await["n"], 1);
}

#[sqlx::test]
async fn replace_draft_writes_the_whole_draft(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED, DRAFT]).await).await;
    let replace = json!([{"actionType": "sanity.action.document.replaceDraft",
        "publishedId": "a", "attributes": {"_id": "drafts.a", "_type": "t", "m": 5}}]);
    ok(&server, "t1", replace).await;
    let draft = doc(&server, "drafts.a").await;
    assert_eq!((&draft["m"], draft.get("n")), (&json!(5), None));
}

#[sqlx::test]
async fn version_create_and_replace_write_the_version(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED]).await).await;
    let create = json!([{"actionType": "sanity.action.document.version.create",
        "publishedId": "a", "document": {"_id": "versions.r1.a", "_type": "t", "n": 3}}]);
    ok(&server, "t1", create).await;
    assert_eq!(doc(&server, "versions.r1.a").await["n"], 3);
    let replace = json!([{"actionType": "sanity.action.document.version.replace",
        "document": {"_id": "versions.r1.a", "_type": "t", "n": 4}}]);
    ok(&server, "t2", replace).await;
    assert_eq!(doc(&server, "versions.r1.a").await["n"], 4);
}

#[sqlx::test]
async fn version_create_copies_its_base(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED]).await).await;
    let copy = json!([{"actionType": "sanity.action.document.version.create",
        "publishedId": "a", "baseId": "a", "versionId": "versions.r1.a"}]);
    ok(&server, "t1", copy).await;
    assert_eq!(doc(&server, "versions.r1.a").await["n"], 1);
}

#[sqlx::test]
async fn version_discard_deletes_the_version(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[PUBLISHED, VERSION]).await).await;
    let discard = json!([{"actionType": "sanity.action.document.version.discard",
        "versionId": "versions.r1.a"}]);
    ok(&server, "t1", discard).await;
    assert_eq!(doc(&server, "versions.r1.a").await, Value::Null);
}

#[sqlx::test]
async fn version_unpublish_keeps_the_published_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED, VERSION]).await).await;
    let unpublish = json!([{"actionType": "sanity.action.document.version.unpublish",
        "versionId": "versions.r1.a", "publishedId": "a"}]);
    ok(&server, "t1", unpublish).await;
    assert_eq!(doc(&server, "a").await["n"], 1);
    assert_eq!(doc(&server, "versions.r1.a").await["_rev"], "t1");
}

/// The actions of one request are one transaction: every document carries
/// its id as `_rev`.
#[sqlx::test]
async fn actions_of_one_request_commit_together(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let both = json!([
        {"actionType": "sanity.action.document.create", "publishedId": "a",
         "attributes": {"_id": "drafts.a", "_type": "t"}, "ifExists": "fail"},
        {"actionType": "sanity.action.document.publish", "draftId": "drafts.a",
         "publishedId": "a"}]);
    ok(&server, "t1", both).await;
    assert_eq!(doc(&server, "a").await["_rev"], "t1");
    assert_eq!(doc(&server, "drafts.a").await, Value::Null);
}

#[sqlx::test]
async fn dry_run_writes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[DRAFT]).await).await;
    let body = json!({"dryRun": true, "transactionId": "t1", "actions": [
        {"actionType": "sanity.action.document.publish", "draftId": "drafts.a",
         "publishedId": "a"}]});
    let (status, answer) = super::support::act_at(
        &server,
        super::support::STUDIO,
        &body,
        &[crate::data::lake::ADMIN],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(doc(&server, "a").await, Value::Null);
    assert_eq!(doc(&server, "drafts.a").await["n"], 2);
}
