//! Each error shape of `/data/actions`, the API
//! versions it exists at, and admission. A refused request writes nothing.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{STUDIO, act, act_at, assert_refused, doc};
use crate::data::lake::{ADMIN, server, store};

const PUBLISHED: &str = r#"{"_id":"a","_type":"t","n":1}"#;
const DRAFT: &str = r#"{"_id":"drafts.a","_type":"t","n":2}"#;

fn publish(draft_rev: Option<&str>) -> Value {
    let mut action = json!({"actionType": "sanity.action.document.publish",
        "draftId": "drafts.a", "publishedId": "a"});
    if let Some(rev) = draft_rev {
        action["ifDraftRevisionId"] = json!(rev);
    }
    action
}

fn create_draft(if_exists: &str) -> Value {
    json!({"actionType": "sanity.action.document.create", "publishedId": "a",
        "attributes": {"_id": "drafts.a", "_type": "t"}, "ifExists": if_exists})
}

#[sqlx::test]
async fn a_missing_document_is_a_404_action_error(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let (status, answer) = act(&server, "t1", json!([create_draft("fail"), publish(None)])).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = act(&server, "t2", json!([publish(None)])).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_refused(&answer, "documentNotFoundError", 0);
}

#[sqlx::test]
async fn a_stale_revision_is_a_409_with_its_own_type(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[DRAFT]).await).await;
    let (status, answer) = act(&server, "t1", json!([publish(Some("stale"))])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);
    assert_eq!(doc(&server, "a").await, Value::Null);
}

#[sqlx::test]
async fn an_existing_document_is_a_409_with_its_own_type(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[DRAFT]).await).await;
    let (status, answer) = act(&server, "t1", json!([create_draft("fail")])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentAlreadyExistsError", 0);
    let (status, answer) = act(&server, "t2", json!([create_draft("ignore")])).await;
    assert_eq!(status, StatusCode::OK, "ifExists ignore: {answer}");
}

#[sqlx::test]
async fn a_delete_leaving_an_unlisted_draft_is_a_409_action_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED, DRAFT]).await).await;
    let delete = json!([{"actionType": "sanity.action.document.delete", "publishedId": "a",
        "includeDrafts": []}]);
    let (status, answer) = act(&server, "t1", delete).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "actionError", 0);
    assert_eq!(doc(&server, "a").await["n"], 1);
}

/// The failing action's index, not the first: the earlier action is not
/// written either.
#[sqlx::test]
async fn an_invalid_action_is_a_400_at_its_index(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[DRAFT]).await).await;
    let wrong = json!({"actionType": "sanity.action.document.publish",
        "draftId": "drafts.a", "publishedId": "drafts.a"});
    let (status, answer) = act(&server, "t1", json!([create_draft("ignore"), wrong])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 1);
    let (status, answer) = act(
        &server,
        "t2",
        json!([{"actionType": "sanity.action.document.edit",
        "draftId": "drafts.a", "publishedId": "a", "patch": {"bogus": 1}}]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);
}

/// A version whose `_system` a client wrote as a non-object cannot be
/// marked for unpublish: the client's 400, not a 500.
#[sqlx::test]
async fn a_client_written_system_field_is_a_400_action_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let version = r#"{"_id":"versions.r1.a","_type":"t","_system":"x"}"#;
    let server = server(store(pool, &connect, &[PUBLISHED, version]).await).await;
    let unpublish = json!([{"actionType": "sanity.action.document.version.unpublish",
        "versionId": "versions.r1.a", "publishedId": "a"}]);
    let (status, answer) = act(&server, "t1", unpublish).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);
}

/// A refusal of the whole request, not of one action, is an
/// `httpBadRequest` naming no action.
#[sqlx::test]
async fn a_transaction_id_too_long_is_an_action_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let (status, answer) = act(&server, &"t".repeat(200), json!([create_draft("fail")])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["type"], "httpBadRequest", "{answer}");
    assert!(answer["error"].get("items").is_none(), "{answer}");
}

/// Before 2025-02-19 a document action naming a version id is refused
/// at its index.
#[sqlx::test]
async fn a_version_id_before_release_versions_is_refused_at_its_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[PUBLISHED]).await).await;
    let edit = json!({"actionType": "sanity.action.document.edit",
        "draftId": "versions.r1.a", "publishedId": "a", "patch": {"set": {"n": 2}}});
    let body = json!({"actions": [create_draft("fail"), edit]});
    let (status, answer) = act_at(&server, "2025-02-18", &body, &[ADMIN]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 1);
}

#[sqlx::test]
async fn an_unknown_field_or_action_type_is_an_http_bad_request(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    for body in [
        json!({"actions": [], "bogus": true}),
        json!({"actions": [{"actionType": "sanity.action.document.bogus"}]}),
        json!({"actions": [{"actionType": "sanity.action.document.discard",
            "draftId": "drafts.a", "extra": 1}]}),
    ] {
        let (status, answer) = act_at(&server, STUDIO, &body, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(answer["error"]["type"], "httpBadRequest", "{answer}");
    }
}

#[sqlx::test]
async fn release_actions_cannot_be_mixed_with_document_actions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create_rel = json!({"actionType": "sanity.action.release.create", "releaseId": "r1"});
    // Mixed [document, release] batch stays 400 httpBadRequest at index 1 and writes nothing.
    let (status, answer) = act(&server, "t1", json!([create_draft("fail"), create_rel])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 1);
    assert_eq!(doc(&server, "drafts.a").await, Value::Null);
    assert_eq!(doc(&server, "_.releases.r1").await, Value::Null);
    // Standalone release action succeeds cleanly.
    let (status, answer) = act(&server, "t2", json!([create_rel])).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"transactionId": "t2"}));
    assert_eq!(doc(&server, "_.releases.r1").await["state"], "active");
}

#[sqlx::test]
async fn the_endpoint_and_version_actions_exist_from_their_api_versions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"actions": [create_draft("fail")]});
    for version in ["1", "2024-05-22"] {
        let (status, answer) = act_at(&server, version, &body, &[]).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "v{version}, anonymous: {answer}"
        );
        // The hosted body exactly (oracle `document-actions`, v1 probes).
        assert_eq!(answer, json!({"error": {"type": "httpNotFound"}}));
    }
    let (status, answer) = act_at(&server, "2024-05-23", &body, &[ADMIN]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let version = json!({"actions": [{"actionType": "sanity.action.document.version.discard",
        "versionId": "versions.r1.a"}]});
    let (status, answer) = act_at(&server, "2025-02-18", &version, &[ADMIN]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);
}

#[sqlx::test]
async fn an_anonymous_caller_is_refused_before_the_body_is_read(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"actions": "not even actions"});
    let (status, _) = act_at(&server, STUDIO, &body, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn variant_actions_respect_api_version_and_mixing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let variant = json!({
        "actionType": "sanity.action.variant.definition.create",
        "variantId": "var-one"
    });
    let archive = json!({"actionType": "sanity.action.release.archive", "releaseId": "r1"});

    // Before 2025-08-18: 400 httpBadRequest at the variant action's index.
    let before = json!({"actions": [create_draft("fail"), variant]});
    let (status, answer) = act_at(&server, "2025-08-17", &before, &[ADMIN]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 1);

    // From 2025-08-18: executes cleanly (M5-V2).
    let single = json!({"actions": [variant]});
    let (status, answer) = act_at(&server, "2025-08-18", &single, &[ADMIN]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Mixing a variant action with a release action is 400 httpBadRequest at index 1.
    for mixed in [
        json!({"actions": [archive, variant]}),
        json!({"actions": [variant, archive]}),
    ] {
        let (status, answer) = act_at(&server, "2025-08-18", &mixed, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mixed}: {answer}");
        assert_refused(&answer, "httpBadRequest", 1);
    }
}

/// Release and variant actions decode into typed batches and route through
/// `Store::commit`: a missing dataset answers 404 before reaching the commit
/// planner, and both releases (M5-R2) and variants (M5-V2) commit cleanly.
#[sqlx::test]
async fn actions_route_release_and_variant_kinds(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let release = json!({"actions": [
        {"actionType": "sanity.action.release.create", "releaseId": "r1"}
    ]});
    let variant = json!({"actions": [
        {"actionType": "sanity.action.variant.definition.create", "variantId": "var-one"}
    ]});

    // Existing dataset reaches `Store::commit`: both releases (M5-R2) and
    // variants (M5-V2) commit cleanly.
    let (status, answer) = act_at(&server, "2025-08-18", &release, &[ADMIN]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(
        answer["transactionId"].as_str().is_some(),
        "expected transactionId from release create, got {answer}"
    );

    let (status, answer) = act_at(&server, "2025-08-18", &variant, &[ADMIN]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["transactionId"].is_string(), "{answer}");

    // Missing dataset answers 404 DatasetNotFound (proving the decoder did not
    // short-circuit with 501 before reaching the store).
    for body in [&release, &variant] {
        let response = server
            .send(
                "POST",
                crate::data::lake::HOST,
                "/v2025-08-18/data/actions/missing",
                &[ADMIN],
                &body.to_string(),
            )
            .await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{body}");
    }
}
