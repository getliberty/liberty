//! `release.import` (`attributes` and `document` spellings, `ifExists`) and
//! release error mappings (404, 409 `documentAlreadyExistsError` /
//! `documentRevisionIDDoesNotMatchError`, 400 `validationError` and
//! `httpBadRequest`; OQ-29, oracle `release-lifecycle`).

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::ok_act;
use crate::data::actions::support::{act, assert_refused, doc};
use crate::data::lake::{server, store};

async fn assert_release_error_mappings(server: &TestServer) {
    // Stale `patch.ifRevisionID` -> 409 documentRevisionIDDoesNotMatchError.
    let (status, answer) = act(
        server,
        "tx-stale",
        json!([{
            "actionType": "sanity.action.release.edit",
            "releaseId": "rel-imp",
            "patch": {"ifRevisionID": "wrong-rev", "set": {"metadata.title": "Nope"}}
        }]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);

    // Deleting an active release -> 400 validationError (OQ-29); a missing
    // release -> 400 validationError "was not found".
    let (status, answer) = act(
        server,
        "tx-bad-del",
        json!([{"actionType": "sanity.action.release.delete", "releaseId": "rel-imp"}]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "validationError", 0);
    // Patching outside `metadata` -> 400 httpBadRequest.
    let (status, answer) = act(
        server,
        "tx-bad-path",
        json!([{
            "actionType": "sanity.action.release.edit",
            "releaseId": "rel-imp",
            "patch": {"set": {"state": "published"}}
        }]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);
    // Reserved release ids (`drafts`, `published`) -> 400.
    for reserved in ["drafts", "published"] {
        let (status, answer) = act(
            server,
            &format!("tx-res-{reserved}"),
            json!([{"actionType": "sanity.action.release.create", "releaseId": reserved}]),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reserved}: {answer}");
    }
    let (status, answer) = act(
        server,
        "tx-missing",
        json!([{"actionType": "sanity.action.release.publish", "releaseId": "no-such-rel"}]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "validationError", 0);
}

#[sqlx::test]
async fn release_import_and_error_mappings_match_wire_contract(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({
        "_id": "_.releases.rel-imp",
        "_type": "system.release",
        "name": "rel-imp",
        "state": "active",
        "metadata": {"title": "Imported", "releaseType": "undecided"}
    });
    ok_act(
        &server,
        "tx-imp-1",
        json!([{"actionType": "sanity.action.release.import", "releaseId": "rel-imp",
            "attributes": body, "ifExists": "fail"}]),
    )
    .await;
    // Duplicate create -> 409 documentAlreadyExistsError.
    let (status, answer) = act(
        &server,
        "tx-dup",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-imp"}]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentAlreadyExistsError", 0);

    // Import replace with `document` spelling updates metadata.
    let mut replaced = body.clone();
    replaced["metadata"]["title"] = json!("Replaced");
    ok_act(
        &server,
        "tx-imp-rep",
        json!([{"actionType": "sanity.action.release.import", "releaseId": "rel-imp",
            "document": replaced, "ifExists": "replace"}]),
    )
    .await;
    assert_eq!(
        doc(&server, "_.releases.rel-imp").await["metadata"]["title"],
        "Replaced"
    );

    assert_release_error_mappings(&server).await;
}
