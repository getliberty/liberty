//! `resultSourceMap` (`true` and `withKeyArraySelector`, OQ-13) on `/data/query`.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{JSON, without_ms};
use crate::data::lake::{HOST, server, store};

/// Oracle `result-source-map` (OQ-13): `withKeyArraySelector`, `true`, POST,
/// whole-document `*[_id == $id][0]`, projection `*[_id == $id][0]{label}`,
/// and omission when not requested.
#[sqlx::test]
async fn query_result_source_map_matches_hosted_fixture(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"s1","_type":"post","title":"T","body":[{"_key":"k1","_type":"block","text":"a"},{"_key":"k2","_type":"block","text":"b"}],"tags":["x","y"],"author":{"name":"N"}}"#,
        r#"{"_id":"smoke-1","_type":"smoke","label":"stega smoke test","items":[{"_key":"a","label":"first"}]}"#,
    ];
    let server = server(store(pool, &connect, &docs).await).await;
    let oracle_query = r#"*[_id == "s1"][0]{title, "texts": body[].text, "second": body[_key == "k2"][0].text, tags, "name": author.name}"#;

    // 1. withKeyArraySelector on v2025-02-19 and v2021-03-25 (via POST with URL param).
    let expected_keyed = json!({
        "documents": [{"_id": "s1", "_type": "post"}],
        "mappings": {
            "$['name']": {"source": {"document": 0, "path": 0, "type": "documentValue"}, "type": "value"},
            "$['second']": {"source": {"document": 0, "path": 2, "type": "documentValue"}, "type": "value"},
            "$['tags']": {"source": {"document": 0, "path": 3, "type": "documentValue"}, "type": "value"},
            "$['texts'][0]": {"source": {"document": 0, "path": 1, "type": "documentValue"}, "type": "value"},
            "$['texts'][1]": {"source": {"document": 0, "path": 2, "type": "documentValue"}, "type": "value"},
            "$['title']": {"source": {"document": 0, "path": 4, "type": "documentValue"}, "type": "value"}
        },
        "paths": [
            "$['author']['name']",
            "$['body'][?(@._key=='k1')]['text']",
            "$['body'][?(@._key=='k2')]['text']",
            "$['tags']",
            "$['title']"
        ]
    });
    let post_body = json!({"query": oracle_query}).to_string();
    for version in ["v2025-02-19", "v2021-03-25"] {
        let path = format!("/{version}/data/query/d1?resultSourceMap=withKeyArraySelector");
        let resp = server.send("POST", HOST, &path, &[JSON], &post_body).await;
        assert_eq!(resp.status, StatusCode::OK, "{version}");
        let body = without_ms(resp.json());
        assert_eq!(body["resultSourceMap"], expected_keyed, "{version}");
    }

    // 2. resultSourceMap=true uses numeric indices instead of _key selectors.
    let resp_index = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1?resultSourceMap=true",
            &[JSON],
            &post_body,
        )
        .await;
    assert_eq!(resp_index.status, StatusCode::OK);
    let body_index = resp_index.json();
    assert_eq!(
        body_index["resultSourceMap"]["paths"],
        json!([
            "$['author']['name']",
            "$['body'][0]['text']",
            "$['body'][1]['text']",
            "$['tags']",
            "$['title']"
        ])
    );

    // 3. Absent resultSourceMap omits the key entirely.
    let resp_plain = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1",
            &[JSON],
            &post_body,
        )
        .await;
    assert_eq!(resp_plain.status, StatusCode::OK);
    assert!(resp_plain.json().get("resultSourceMap").is_none());

    // 4. Whole document query (*[_id == $id][0]) and projection (*[_id == $id][0]{label}).
    let whole = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=*%5B_id%20%3D%3D%20%24id%5D%5B0%5D&%24id=%22smoke-1%22&resultSourceMap=withKeyArraySelector",
        )
        .await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(
        whole.json()["resultSourceMap"],
        json!({
            "documents": [{"_id": "smoke-1", "_type": "smoke"}],
            "mappings": {
                "$": {"source": {"document": 0, "path": 0, "type": "documentValue"}, "type": "value"}
            },
            "paths": ["$"]
        })
    );

    let projected = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=*%5B_id%20%3D%3D%20%24id%5D%5B0%5D%7Blabel%7D&%24id=%22smoke-1%22&resultSourceMap=withKeyArraySelector",
        )
        .await;
    assert_eq!(projected.status, StatusCode::OK);
    assert_eq!(
        projected.json()["resultSourceMap"],
        json!({
            "documents": [{"_id": "smoke-1", "_type": "smoke"}],
            "mappings": {
                "$['label']": {"source": {"document": 0, "path": 0, "type": "documentValue"}, "type": "value"}
            },
            "paths": ["$['label']"]
        })
    );
}
