//! Visibility, read-grant, query-parameter and 404 tests for `/data/export`.

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use liberty_store::DocumentBody;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{
    BASE, HOST, MIXED_DOCS, create_role, create_session, get_export, grant_server, line_ids,
    ndjson_lines,
};
use crate::data::lake;

#[sqlx::test]
async fn anonymous_on_public_dataset_sees_only_published_root_docs(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, MIXED_DOCS).await;
    let server = lake::server(store).await;

    let (status, content_type, body) = get_export(&server, HOST, BASE, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));
    let docs = ndjson_lines(&body);
    let mut ids = line_ids(&docs);
    ids.sort_unstable();
    assert_eq!(ids, ["art-1", "art-2", "author-1"]);
}

#[sqlx::test]
async fn anonymous_on_private_and_custom_datasets_returns_200_empty_stream(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    for (name, acl) in [("priv", AclMode::Private), ("customds", AclMode::Custom)] {
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: name.parse().unwrap(),
        };
        lake::dataset_in(&store, &scope, acl).await;
        let handle = store.dataset(&scope).await.unwrap();
        let docs: Vec<Result<_, std::convert::Infallible>> = MIXED_DOCS
            .iter()
            .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
            .collect();
        store.import(&handle, docs, "seed").await.unwrap();
    }
    let server = lake::server(store).await;

    for path in [
        "/v2025-02-19/data/export/priv",
        "/v2025-02-19/data/export/customds",
    ] {
        let (status, content_type, body) = get_export(&server, HOST, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));
        assert!(
            body.is_empty(),
            "{path}: expected empty stream, got {body:?}"
        );
    }
}

#[sqlx::test]
async fn authenticated_admin_sees_all_docs_and_preserves_key_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let ordered_doc = r#"{"z":1,"_id":"key-order","_type":"article","a":2,"m":3}"#;
    let mut docs = MIXED_DOCS.to_vec();
    docs.push(ordered_doc);
    let store = lake::store(pool, &connect, &docs).await;
    let server = lake::server(store).await;

    let (status, content_type, body) = get_export(&server, HOST, BASE, Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));

    let parsed = ndjson_lines(&body);
    let mut ids = line_ids(&parsed);
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            "_.releases.r1",
            "art-1",
            "art-2",
            "author-1",
            "drafts.art-1",
            "key-order",
            "versions.r1.art-1",
        ]
    );

    let raw_key_order = body
        .lines()
        .find(|line| line.contains(r#""_id":"key-order""#))
        .expect("key-order line present");
    let z_pos = raw_key_order.find(r#""z":1"#).unwrap();
    let a_pos = raw_key_order.find(r#""a":2"#).unwrap();
    let m_pos = raw_key_order.find(r#""m":3"#).unwrap();
    assert!(
        z_pos < a_pos && a_pos < m_pos,
        "stored JSON key order must be preserved verbatim: {raw_key_order}"
    );
}

#[sqlx::test]
async fn custom_read_grant_filters_both_pushable_and_residual(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, MIXED_DOCS).await;
    create_role(
        &store,
        "articles-published",
        r#"[{"filter":"_type == \"article\" && !(_id in path(\"drafts.**\")) && !(_id in path(\"versions.**\"))","permissions":["read"]}]"#,
    )
    .await;
    create_role(
        &store,
        "open-tagged",
        r#"[{"filter":"\"open\" in tags","permissions":["read"]}]"#,
    )
    .await;
    let pushable_token = create_session(&store, "u-push", "articles-published").await;
    let residual_token = create_session(&store, "u-resid", "open-tagged").await;
    let server = grant_server(store).await;

    // Exact pushable grant: only published articles, even when `types` asks for `author`.
    let (status, _, body) = get_export(
        &server,
        HOST,
        &format!("{BASE}?types=article,author"),
        Some(&pushable_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(line_ids(&ndjson_lines(&body)), ["art-1", "art-2"]);

    // Asking only for an ungranted type yields empty 200.
    let (status, _, body) = get_export(
        &server,
        HOST,
        &format!("{BASE}?types=author"),
        Some(&pushable_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.is_empty(), "{body}");

    // Residual GROQ grant (`"open" in tags`): excludes `art-2` and `_.releases.r1`.
    let (status, _, body) = get_export(&server, HOST, BASE, Some(&residual_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        line_ids(&ndjson_lines(&body)),
        ["art-1", "author-1", "drafts.art-1", "versions.r1.art-1"]
    );
}

#[sqlx::test]
async fn types_and_tag_parameters_filter_exact_type(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, MIXED_DOCS).await;
    let server = lake::server(store).await;

    let (status, _, body) = get_export(
        &server,
        HOST,
        &format!("{BASE}?types=article,author&tag=my.export"),
        Some("admin-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let docs = ndjson_lines(&body);
    let mut ids = line_ids(&docs);
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            "art-1",
            "art-2",
            "author-1",
            "drafts.art-1",
            "versions.r1.art-1"
        ]
    );

    // Empty `types=` returns all visible documents; missing type returns empty 200.
    let (status, _, body) = get_export(&server, HOST, &format!("{BASE}?types="), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        line_ids(&ndjson_lines(&body)),
        ["art-1", "art-2", "author-1"]
    );

    let (status, _, body) =
        get_export(&server, HOST, &format!("{BASE}?types=nonexistent"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.is_empty(), "{body}");
}

#[sqlx::test]
async fn strict_query_validation_and_404_responses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, MIXED_DOCS).await;
    let server = lake::server(store).await;

    // Unknown parameter -> 400 httpUnknownQueryStringParameters
    let (status, _, body) = get_export(&server, HOST, &format!("{BASE}?drafts=true"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({
            "error": {
                "type": "httpUnknownQueryStringParameters",
                "description": "Unknown query parameter \"drafts\"",
                "names": ["drafts"],
            }
        })
    );

    // Duplicate parameters -> 400 httpBadRequest
    for query in [
        "types=article&types=author",
        "nextCursor=&nextCursor=",
        "tag=a&tag=b",
    ] {
        let (status, _, body) = get_export(&server, HOST, &format!("{BASE}?{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["error"]["type"], "httpBadRequest", "{query}: {body}");
    }

    // Invalid and oversized cursors -> 400 httpBadRequest with exact message
    let oversized = "A".repeat(257);
    for bad in ["x", oversized.as_str()] {
        let (status, _, body) =
            get_export(&server, HOST, &format!("{BASE}?nextCursor={bad}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({
                "error": {
                    "type": "httpBadRequest",
                    "description": format!("invalid cursor value \"{bad}\"."),
                }
            })
        );
    }

    // Unknown Bearer token -> 401
    let (status, _, body) = get_export(&server, HOST, BASE, Some("bogus-token")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Unknown dataset & unknown project -> 404
    let (status, _, body) =
        get_export(&server, HOST, "/v2025-02-19/data/export/missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, _, body) = get_export(&server, "missingproj.localhost", BASE, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["errorCode"], "SIO-404-PNF");
}
