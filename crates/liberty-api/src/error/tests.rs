//! Tests of the error mapping and both bodies.

use http::StatusCode;
use liberty_store::{SchemaMismatchKind, StoreError};
use liberty_wire::error::codes::{ConflictCode, ErrorCode, ErrorShape, SanityErrorCode};
use serde_json::{Value, json};

use super::*;
use crate::host::HostError;

fn body(error: &ApiError) -> Value {
    match error.code().shape() {
        ErrorShape::Lake => serde_json::to_value(error.lake_body()).unwrap(),
        ErrorShape::Boom => serde_json::to_value(error.boom_body()).unwrap(),
    }
}

#[test]
fn query_parse_uses_the_lake_envelope() {
    let error = ApiError::QueryParse {
        description: "unexpected token".into(),
        query: "*[".into(),
        start: Some(1),
        end: Some(2),
    };
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body(&error),
        json!({"error": {"type": "queryParseError", "description": "unexpected token",
            "query": "*[", "start": 1, "end": 2}})
    );
}

/// Oracle `mutate-results-and-options`: a reused transaction id is a
/// top-level 409 naming it.
#[test]
fn a_transaction_conflict_is_top_level_with_its_id() {
    let error = ApiError::MutationConflict {
        code: ConflictCode::new(ErrorCode::TransactionAlreadyExists),
        description: "A transaction with the ID \"t\" already exists".into(),
        id: Some("t".into()),
    };
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(
        body(&error),
        json!({"error": {"type": "transactionAlreadyExistsError",
            "description": "A transaction with the ID \"t\" already exists", "id": "t"}})
    );
}

/// Every typed write failure in both envelopes: the `mutationError` with
/// it as the item, and the refused action with it alone.
#[test]
fn error_codes_render_409_types_at_top_level() {
    let failures = [
        WriteFailure::not_found("abc123"),
        WriteFailure::already_exists("abc123"),
        WriteFailure::revision_mismatch("abc123", Some("r1".into()), "wrong-revision"),
        WriteFailure::invalid("Document \"a\": bad patch"),
    ];
    let bodies: Vec<Value> = failures
        .iter()
        .flat_map(|failure| {
            [
                body(&ApiError::Mutation {
                    failure: failure.clone(),
                    index: Some(2),
                }),
                body(&ApiError::ActionRefused(failure.clone())),
            ]
        })
        .collect();
    insta::assert_json_snapshot!(bodies);
}

/// Oracle `patch-missing-document`, verbatim: 404, the hosted top
/// description and the typed item.
#[test]
fn a_patch_of_a_missing_document_is_the_hosted_404() {
    let error = ApiError::Mutation {
        failure: WriteFailure::not_found("abc123"),
        index: Some(0),
    };
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body(&error),
        json!({"error": {
            "description": "Mutation failed: The document with the ID \"abc123\" was not found",
            "items": [{"error": {
                "description": "The document with the ID \"abc123\" was not found",
                "id": "abc123", "type": "documentNotFoundError"}, "index": 0}],
            "type": "mutationError"}})
    );
}

/// Oracle `mutate-revision-checks`, verbatim.
#[test]
fn a_revision_mismatch_names_both_revisions() {
    let error = ApiError::Mutation {
        failure: WriteFailure::revision_mismatch("abc123", Some("r1".into()), "wrong-revision"),
        index: Some(0),
    };
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let text =
        "Document \"abc123\" has unexpected revision ID (\"r1\"), expected \"wrong-revision\"";
    assert_eq!(
        body(&error),
        json!({"error": {"description": format!("Mutation failed: {text}"),
            "items": [{"error": {"currentRevisionID": "r1", "description": text,
                "expectedRevisionID": "wrong-revision",
                "type": "documentRevisionIDDoesNotMatchError"}, "index": 0}],
            "type": "mutationError"}})
    );
}

/// Oracle `document-actions`: a refused action sends the typed error alone.
#[test]
fn a_refused_action_sends_its_typed_error_alone() {
    let error = ApiError::ActionRefused(WriteFailure::not_found("post3"));
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body(&error),
        json!({"error": {"description": "The document with the ID \"post3\" was not found",
            "id": "post3", "type": "documentNotFoundError"}})
    );
    let release = ApiError::ActionRefused(WriteFailure::release_not_found("rOracle"));
    assert_eq!(release.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body(&release),
        json!({"error": {"description": "Release \"rOracle\" was not found",
            "type": "validationError", "value": {"Kind": {"string_value": "rOracle"}}}})
    );
}

/// A5: a caller who may not write gets a 403 `mutationError` with an
/// `insufficientPermissionsError` item.
#[test]
fn a_refused_write_is_a_mutation_error_with_a_permission_item() {
    let error = ApiError::PermissionDenied("You may not write".into());
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body(&error),
        json!({"error": {"type": "mutationError", "description": "Mutation failed",
            "items": [{"error": {"type": "insufficientPermissionsError",
                "description": "You may not write"}}]}})
    );
}

#[test]
fn unauthorized_carries_the_error_code() {
    let error = ApiError::Unauthorized {
        message: "Session not found".into(),
        error_code: Some(SanityErrorCode::SessionNotFound),
    };
    assert_eq!(
        body(&error),
        json!({"statusCode": 401, "error": "Unauthorized",
            "message": "Session not found", "errorCode": "SIO-401-ANF"})
    );
}

#[test]
fn internal_errors_hide_their_detail() {
    let error = ApiError::internal("pool exhausted");
    assert_eq!(
        body(&error),
        json!({"statusCode": 500, "error": "Internal Server Error",
            "message": "Internal Server Error"})
    );
}

#[test]
fn store_errors_map_to_typed_responses() {
    let scope = liberty_core::DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    assert_eq!(
        body(&ApiError::from(StoreError::DatasetNotFound(scope.clone()))),
        // The hosted text (oracle `missing-dataset`, OQ-14).
        json!({"statusCode": 404, "error": "Dataset not found",
            "message": "Dataset \"d1\" not found for project ID \"p1\""})
    );
    assert_eq!(
        ApiError::from(StoreError::ProjectNotFound),
        ApiError::ProjectNotFound
    );
    let exists = ApiError::from(StoreError::DatasetExists(scope.clone()));
    assert_eq!(exists.code(), ErrorCode::Validation);
    let addon_limit = ApiError::from(StoreError::AddonLimitExceeded {
        parent: scope.clone(),
        profile: liberty_store::AddonProfile::Comments,
    });
    assert_eq!(addon_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body(&addon_limit),
        json!({
            "statusCode": 400,
            "error": "Bad Request",
            "message": "Number of datasets with dataset profile \"comments\" for dataset \"d1\" would exceed the limit of 1"
        })
    );
    let bad_addon_name = ApiError::from(StoreError::InvalidAddonDatasetName {
        parent: scope,
        reason: liberty_core::DatasetNameError::TooLong,
    });
    assert_eq!(bad_addon_name.code(), ErrorCode::Validation);
    let invalid = ApiError::from(StoreError::InvalidDocument {
        id: "a b".into(),
        reason: "invalid `_id`".into(),
    });
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    // Infrastructure failures are 500s whose detail is not sent.
    let failure = ApiError::from(StoreError::SchemaMismatch(SchemaMismatchKind::Changed(9)));
    assert_eq!(
        body(&failure),
        json!({"statusCode": 500, "error": "Internal Server Error",
            "message": "Internal Server Error"})
    );
    // A broken store invariant is the server's bug, never a "retry later".
    let closed = ApiError::from(StoreError::SnapshotClosed);
    assert_eq!(closed.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

/// A wrong host clock is the server's fault: a 500, never a 401 that would
/// sign the client out, wherever it surfaces.
#[test]
fn a_clock_error_is_a_500_on_every_path() {
    let clock =
        || liberty_core::ClockError::from(liberty_core::TimestampOutOfRange { micros: i64::MAX });
    for error in [
        ApiError::from(clock()),
        ApiError::from(liberty_auth::AuthError::Clock(clock())),
        ApiError::from(StoreError::Clock(clock())),
    ] {
        assert_eq!(
            error.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{error:?}"
        );
    }
}

#[test]
fn routing_errors_use_the_boom_shape_and_keep_their_detail() {
    assert_eq!(
        body(&ApiError::UnknownHost(HostError::UnknownSuffix)),
        json!({"statusCode": 400, "error": "Bad Request",
            "message": "unknown host: host does not end in a configured API suffix"})
    );
    let version = "v2".parse::<liberty_core::ApiVersion>().unwrap_err();
    assert_eq!(ApiError::from(version).status(), StatusCode::BAD_REQUEST);
}

#[test]
fn each_not_found_kind_keeps_its_message() {
    // Unverified texts (no oracle fixture yet); this pins what clients see today.
    for (kind, message) in [
        (NotFoundKind::Route, "Not found"),
        (NotFoundKind::InertEndpoint, "Not Found"),
        (NotFoundKind::Asset, "asset not found"),
        (NotFoundKind::DevLogin, "The dev login is not enabled"),
        (NotFoundKind::PasswordLogin, "Password login is not enabled"),
    ] {
        assert_eq!(
            body(&ApiError::NotFound(kind)),
            json!({"statusCode": 404, "error": "Not Found", "message": message}),
            "{kind:?}"
        );
    }
    let asset = ApiError::from(liberty_assets::AssetError::NotFound);
    assert_eq!(asset, ApiError::NotFound(NotFoundKind::Asset));
}

/// A task that did not return: panicked, or cancelled.
async fn join_failure(panics: bool) -> tokio::task::JoinError {
    let task = tokio::spawn(async move {
        assert!(!panics, "evaluation bug");
        std::future::pending::<()>().await;
    });
    if !panics {
        task.abort();
    }
    task.await.unwrap_err()
}

#[tokio::test]
async fn a_panicked_task_is_a_500_and_a_cancelled_one_a_503() {
    let panicked = ApiError::from(join_failure(true).await);
    assert_eq!(panicked.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        ApiError::from(join_failure(false).await),
        ApiError::Overloaded(None)
    );
    // The store's blocking task takes the same mapping.
    let store = StoreError::BlockingTask(join_failure(false).await);
    assert_eq!(ApiError::from(store), ApiError::Overloaded(None));
}
