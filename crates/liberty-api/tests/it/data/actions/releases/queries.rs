//! Release queries over HTTP: Studio's release list query, `sanity::partOfRelease`
//! under `raw` vs `published`, and `perspective=<releaseId>` overlay & unpublish
//! hiding (M5-R3).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{ok_act, query_at};
use crate::data::lake::{server, store};

async fn seed_query_release(server: &liberty_testkit::TestServer) {
    ok_act(
        server,
        "tx-rel",
        json!([{
            "actionType": "sanity.action.release.create",
            "releaseId": "rel-q",
            "metadata": {"title": "Query Release", "releaseType": "asap"}
        }]),
    )
    .await;
    ok_act(
        server,
        "tx-vers",
        json!([
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "doc-1",
                "document": {"_id": "versions.rel-q.doc-1", "_type": "post", "title": "Release 1"}
            },
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "doc-2",
                "baseId": "doc-2",
                "versionId": "versions.rel-q.doc-2"
            },
            {
                "actionType": "sanity.action.document.version.unpublish",
                "versionId": "versions.rel-q.doc-2",
                "publishedId": "doc-2"
            }
        ]),
    )
    .await;
}

#[sqlx::test]
async fn release_perspective_and_part_of_release_queries_over_http(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let seed = [
        r#"{"_id":"doc-1","_type":"post","title":"Published 1"}"#,
        r#"{"_id":"doc-2","_type":"post","title":"Published 2"}"#,
        r#"{"_id":"drafts.doc-1","_type":"post","title":"Draft 1"}"#,
    ];
    let server = server(store(pool, &connect, &seed).await).await;
    seed_query_release(&server).await;

    // Studio's release list query (`createReleaseStore.ts`) works under default (`published`) perspective.
    let list_q = r#"*[_type=="system.release" && _id in path("_.releases.*")]{_id, state, metadata} | order(_createdAt desc)"#;
    let (status, body) = query_at(&server, list_q, json!({}), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"][0]["_id"], "_.releases.rel-q");
    assert_eq!(body["result"][0]["state"], "active");

    // `sanity::partOfRelease` finds versions under `raw`, nothing under `published`.
    let part_q = "*[sanity::partOfRelease($releaseId)] | order(_id asc)._id";
    let (status, raw) = query_at(&server, part_q, json!({"releaseId": "rel-q"}), Some("raw")).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(
        raw["result"],
        json!(["versions.rel-q.doc-1", "versions.rel-q.doc-2"])
    );
    let (status, pub_res) = query_at(
        &server,
        part_q,
        json!({"releaseId": "rel-q"}),
        Some("published"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pub_res}");
    assert_eq!(pub_res["result"], json!([]));

    // `perspective=rel-q,drafts` overlays `doc-1` from the release and hides unpublished `doc-2`.
    let overlay_q = r#"*[_type=="post"] | order(_id asc){_id, _originalId, title}"#;
    let (status, over) = query_at(&server, overlay_q, json!({}), Some("rel-q,drafts")).await;
    assert_eq!(status, StatusCode::OK, "{over}");
    assert_eq!(
        over["result"],
        json!([{"_id": "doc-1", "_originalId": "versions.rel-q.doc-1", "title": "Release 1"}])
    );

    // Studio's metadata aggregator query (`createReleaseMetadataAggregator.ts`) under `raw`.
    let agg_q = r#"{"release_rel_q": *[sanity::partOfRelease("rel-q")]{_updatedAt, "docId": string::split(_id, ".")[2]} | order(_updatedAt desc),}{"_.releases.rel-q": {"updatedAt": release_rel_q[0]._updatedAt, "documentIds": release_rel_q[].docId,},}"#;
    let (status, agg) = query_at(&server, agg_q, json!({}), Some("raw")).await;
    assert_eq!(status, StatusCode::OK, "{agg}");
    assert_eq!(
        agg["result"]["_.releases.rel-q"]["documentIds"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // `/data/doc/d1/doc-1?includeAllVersions=true` returns published, draft, and release version.
    let doc_resp = server
        .request(
            "GET",
            crate::data::lake::HOST,
            "/v2025-02-19/data/doc/d1/doc-1?includeAllVersions=true",
            &[crate::data::lake::ADMIN],
        )
        .await;
    assert_eq!(doc_resp.status, StatusCode::OK);
    let mut doc_ids: Vec<String> = doc_resp.json()["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap().to_owned())
        .collect();
    doc_ids.sort();
    assert_eq!(
        doc_ids,
        vec!["doc-1", "drafts.doc-1", "versions.rel-q.doc-1"]
    );
}
