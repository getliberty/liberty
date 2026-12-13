//! Release API version gating (before 2025-02-19 → 400) and
//! `releaseLimitExceededError` body/status (OQ-18,
//! Plan Q10).

use http::StatusCode;
use liberty_core::ReleaseLimits;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::ok_act;
use crate::data::actions::support::{act, act_at, assert_refused};
use crate::data::lake::{ADMIN, server, store};

fn assert_release_limit_error(status: StatusCode, answer: &Value, expected_limit: u64) {
    // OQ-18 / Plan Q10 default status is 400 until an oracle fixture settles it.
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let error = &answer["error"];
    assert_eq!(error["type"], "releaseLimitExceededError", "{answer}");
    assert_eq!(error["limit"], expected_limit, "{answer}");
    assert!(
        error["description"].as_str().is_some_and(|s| !s.is_empty()),
        "description must be non-empty: {answer}"
    );
    assert!(
        error.get("items").is_none(),
        "releaseLimitExceededError must be top-level without items: {answer}"
    );
}

#[sqlx::test]
async fn release_actions_before_2025_02_19_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"actions": [
        {"actionType": "sanity.action.release.create", "releaseId": "rel-gated"}
    ]});
    for version in ["2024-05-23", "2025-02-18"] {
        let (status, answer) = act_at(&server, version, &body, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "v{version}: {answer}");
        assert_refused(&answer, "httpBadRequest", 0);
    }
    let (status, answer) = act_at(&server, "2025-02-19", &body, &[ADMIN]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["transactionId"].is_string(), "{answer}");
}

#[sqlx::test]
async fn release_limit_error_body(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ReleaseLimits {
        max_releases_per_dataset: Some(1),
        max_versions_per_release: 2,
        ..ReleaseLimits::DEFAULT
    };
    let store = store(pool, &connect, &[]).await.with_release_limits(limits);
    let server = server(store).await;

    ok_act(
        &server,
        "tx-r1",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-cap-1"}]),
    )
    .await;

    // Exceeding `max_releases_per_dataset` returns `releaseLimitExceededError` with `limit: 1`.
    let (status, answer) = act(
        &server,
        "tx-r2-over",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-cap-2"}]),
    )
    .await;
    assert_release_limit_error(status, &answer, 1);

    // Exceeding `max_versions_per_release` on publish returns `releaseLimitExceededError` with `limit: 2`.
    ok_act(
        &server,
        "tx-v3",
        json!([
            {"actionType": "sanity.action.document.version.create", "publishedId": "d1",
             "document": {"_id": "versions.rel-cap-1.d1", "_type": "item"}},
            {"actionType": "sanity.action.document.version.create", "publishedId": "d2",
             "document": {"_id": "versions.rel-cap-1.d2", "_type": "item"}},
            {"actionType": "sanity.action.document.version.create", "publishedId": "d3",
             "document": {"_id": "versions.rel-cap-1.d3", "_type": "item"}}
        ]),
    )
    .await;
    let (status, answer) = act(
        &server,
        "tx-pub-over",
        json!([{"actionType": "sanity.action.release.publish", "releaseId": "rel-cap-1"}]),
    )
    .await;
    assert_release_limit_error(status, &answer, 2);
}
