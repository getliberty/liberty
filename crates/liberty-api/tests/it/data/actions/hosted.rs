//! `/data/actions` against the hosted answers recorded in
//! `conformance/fixtures/oracle/` (`document-actions`, `version-create-*`,
//! `version-replace`, `version-unpublish`, `release-lifecycle`).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{STUDIO, act, doc};
use crate::data::lake::{ADMIN, server, store};

fn not_found(id: &str) -> Value {
    json!({"error": {"description": format!("The document with the ID \"{id}\" was not found"),
        "id": id, "type": "documentNotFoundError"}})
}

/// Each action alone on a missing document: the typed 404 alone; a delete
/// of a missing document is 200 `{}`.
#[sqlx::test]
async fn actions_on_missing_documents(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (action, id) in [
        (
            json!({"actionType": "sanity.action.document.edit", "draftId": "drafts.post3",
                "publishedId": "post3", "patch": {"set": {"count": 1}}}),
            "post3",
        ),
        (
            json!({"actionType": "sanity.action.document.discard", "draftId": "drafts.post5",
                "purge": true}),
            "drafts.post5",
        ),
        (
            json!({"actionType": "sanity.action.document.publish", "draftId": "drafts.post6",
                "ifDraftRevisionId": "rev7", "publishedId": "post6",
                "ifPublishedRevisionId": "rev6"}),
            "drafts.post6",
        ),
        (
            json!({"actionType": "sanity.action.document.unpublish", "draftId": "drafts.post7",
                "publishedId": "post7"}),
            "post7",
        ),
    ] {
        let (status, answer) = act(&server, "t", json!([action])).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        assert_eq!(answer, not_found(id));
    }
    let delete = json!([{"actionType": "sanity.action.document.delete", "publishedId": "post4",
        "includeDrafts": ["drafts.post4"], "purge": true}]);
    let (status, answer) = act(&server, "d", delete).await;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
}

/// OQ-9: an unknown query parameter.
#[sqlx::test]
async fn an_unknown_query_parameter_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"actions": [{"actionType": "sanity.action.document.discard",
        "draftId": "drafts.post9"}]});
    let response = server
        .send(
            "POST",
            crate::data::lake::HOST,
            &format!("/v{STUDIO}/data/actions/d1?oracleUnknown=1"),
            &[ADMIN],
            &body.to_string(),
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json(),
        json!({"error": {"description": "Unknown query parameter \"oracleUnknown\"",
            "names": ["oracleUnknown"], "type": "httpUnknownQueryStringParameters"}})
    );
}

/// A wrong `ifDraftRevisionId` is the typed 409 alone, with both revisions.
#[sqlx::test]
async fn a_stale_publish_names_both_revisions(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let draft = json!([{"actionType": "sanity.action.document.version.create",
        "publishedId": "post8", "document": {"_id": "drafts.post8", "_type": "post"}}]);
    assert_eq!(act(&server, "r3", draft).await.0, StatusCode::OK);
    let publish = json!([{"actionType": "sanity.action.document.publish",
        "draftId": "drafts.post8", "publishedId": "post8", "ifDraftRevisionId": "wrong-revision"}]);
    let (status, answer) = act(&server, "p", publish).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer,
        json!({"error": {"currentRevisionID": "r3",
            "description": "Document \"drafts.post8\" has unexpected revision ID (\"r3\"), expected \"wrong-revision\"",
            "expectedRevisionID": "wrong-revision",
            "type": "documentRevisionIDDoesNotMatchError"}})
    );
}

/// `version.create` from `baseId` stores `_system.base`; a draft that exists
/// is the mutation's 409; a missing version to replace names both ids.
#[sqlx::test]
async fn versions_as_the_hosted_api_writes_them(pool: PgPoolOptions, connect: PgConnectOptions) {
    let base = r#"{"_id":"baseDoc123","_type":"post","title":"baseDoc123"}"#;
    let server = server(store(pool, &connect, &[base]).await).await;
    let base_rev = doc(&server, "baseDoc123").await["_rev"].clone();
    let create = json!([{"actionType": "sanity.action.document.version.create",
        "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": "drafts.targetDoc123"}]);
    assert_eq!(act(&server, "c1", create.clone()).await.0, StatusCode::OK);
    assert_eq!(
        doc(&server, "drafts.targetDoc123").await["_system"],
        json!({"base": {"id": "baseDoc123", "rev": base_rev}})
    );
    let (status, answer) = act(&server, "c2", create).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let text = "Document by ID \"drafts.targetDoc123\" already exists";
    assert_eq!(
        answer,
        json!({"error": {"description": format!("Mutation failed: {text}"),
            "items": [{"error": {"description": text, "id": "drafts.targetDoc123",
                "type": "documentAlreadyExistsError"}, "index": 0}],
            "type": "mutationError"}})
    );
    let replace = json!([{"actionType": "sanity.action.document.version.replace",
        "document": {"_type": "post", "_id": "versions.release789.rel123"}}]);
    let (status, answer) = act(&server, "c3", replace).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        answer,
        json!({"error": {
            "description": "No version document \"versions.release789.rel123\" or published document \"rel123\" exist",
            "id": "versions.release789.rel123", "type": "documentNotFoundError"}})
    );
}

/// OQ-27, OQ-29: edits while scheduled and archived; refused transitions
/// and a missing release are 400 `validationError` with the release id.
#[sqlx::test]
async fn release_lifecycle_answers(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let release = |kind: &str, extra: Value| {
        let mut action = json!({"actionType": format!("sanity.action.release.{kind}"),
            "releaseId": "rOracle"});
        if let (Some(action), Some(extra)) = (action.as_object_mut(), extra.as_object()) {
            action.extend(extra.clone());
        }
        json!([action])
    };
    let metadata = json!({"metadata": {"title": "Oracle", "releaseType": "undecided"}});
    let edit = json!({"patch": {"set": {"metadata": {"title": "E", "releaseType": "undecided"}}}});
    assert_eq!(
        act(&server, "a1", release("create", metadata.clone()))
            .await
            .0,
        StatusCode::OK
    );
    let (status, answer) = act(&server, "a2", release("create", metadata)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer,
        json!({"error": {"description": "there is already a release with that ID",
            "id": "rOracle", "type": "documentAlreadyExistsError"}})
    );
    let (status, answer) = act(&server, "a3", release("unschedule", json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        json!({"error": {
            "description": "Release \"rOracle\": is not permitted to transition from state \"active\" to \"unscheduling\"",
            "type": "validationError", "value": {"Kind": {"string_value": "rOracle"}}}})
    );
    let schedule = json!({"publishAt": "2099-01-01T00:00:00.000Z"});
    assert_eq!(
        act(&server, "a4", release("schedule", schedule)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        act(&server, "a5", release("edit", edit.clone())).await.0,
        StatusCode::OK
    );
    assert_eq!(
        act(&server, "a6", release("unschedule", json!({}))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        act(&server, "a7", release("archive", json!({}))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        act(&server, "a8", release("edit", edit)).await.0,
        StatusCode::OK
    );
    let (status, answer) = act(&server, "a9", release("publish", json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"]["description"],
        "Release \"rOracle\": is not permitted to transition from state \"archived\" to \"scheduling\""
    );
    let missing = json!([{"actionType": "sanity.action.release.publish", "releaseId": "rNone"}]);
    let (status, answer) = act(&server, "b1", missing).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        json!({"error": {"description": "Release \"rNone\" was not found",
            "type": "validationError", "value": {"Kind": {"string_value": "rNone"}}}})
    );
}
