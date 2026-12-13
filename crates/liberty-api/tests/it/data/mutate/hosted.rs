//! `/data/mutate` against the hosted answers recorded in
//! `conformance/fixtures/oracle/` (`patch-missing-document`,
//! `mutate-revision-checks`, `mutate-results-and-options`).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{CLIENT_QUERY, doc, mutate};
use crate::data::lake::{server, store};

/// A patch of a missing document is 404 `mutationError` wrapping
/// `documentNotFoundError`, and the transaction is not applied.
#[sqlx::test]
async fn a_patch_of_a_missing_document_is_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"mutations": [{"patch": {"id": "foo", "set": {"bar": 123}}},
                                    {"createIfNotExists": {"_id": "123", "_type": "baz"}}]});
    let (status, answer) = mutate(&server, CLIENT_QUERY, &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(
        answer,
        json!({"error": {
            "description": "Mutation failed: The document with the ID \"foo\" was not found",
            "items": [{"error": {"description": "The document with the ID \"foo\" was not found",
                "id": "foo", "type": "documentNotFoundError"}, "index": 0}],
            "type": "mutationError"}})
    );
    assert_eq!(doc(&server, "123").await, Value::Null);
}

/// A wrong `ifRevisionID` names both revisions; a delete of a missing
/// document reports no result.
#[sqlx::test]
async fn revision_checks_and_no_op_deletes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create = json!({"mutations": [{"create": {"_id": "abc123", "_type": "counter"}}],
                        "transactionId": "rev1"});
    assert_eq!(
        mutate(&server, CLIENT_QUERY, &create).await.0,
        StatusCode::OK
    );
    let stale = json!({"mutations": [{"patch": {"id": "abc123",
        "ifRevisionID": "wrong-revision", "set": {"visited": true}}}]});
    let (status, answer) = mutate(&server, CLIENT_QUERY, &stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let text =
        "Document \"abc123\" has unexpected revision ID (\"rev1\"), expected \"wrong-revision\"";
    assert_eq!(
        answer,
        json!({"error": {"description": format!("Mutation failed: {text}"),
            "items": [{"error": {"currentRevisionID": "rev1", "description": text,
                "expectedRevisionID": "wrong-revision",
                "type": "documentRevisionIDDoesNotMatchError"}, "index": 0}],
            "type": "mutationError"}})
    );
    let delete = json!({"mutations": [{"delete": {"id": "missing1"}}]});
    let (status, answer) = mutate(&server, CLIENT_QUERY, &delete).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"], json!([]));
}

/// Unknown query parameters are refused (OQ-2: the docs' spelling of the
/// cross-dataset flag is one); the client's spelling is accepted.
#[sqlx::test]
async fn unknown_query_parameters_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create = |id: &str| json!({"mutations": [{"create": {"_id": id, "_type": "post"}}]});
    let (status, _) = mutate(
        &server,
        "skipCrossDatasetReferenceValidation=true",
        &create("r7"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, answer) = mutate(
        &server,
        "skipCrossDatasetReferencesValidation=true",
        &create("r8"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        json!({"error": {
            "description": "Unknown query parameter \"skipCrossDatasetReferencesValidation\"",
            "names": ["skipCrossDatasetReferencesValidation"],
            "type": "httpUnknownQueryStringParameters"}})
    );
}
