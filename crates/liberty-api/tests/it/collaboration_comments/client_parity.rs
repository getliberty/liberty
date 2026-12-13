//! Dataset-backed parity tests for every server behavior exercised by
//! `@sanity/client`'s `collaborationCommentsClient.test.ts` (whose 54
//! `milestone: Later` replays target the unhosted `resourceType=canvas`
//! resource): 11 KiB GET vs POST query fallback, projections, all anchor and
//! deprecated `range` update/clear shapes, write options (`transactionId`,
//! `tag`, `clientVersion`, custom headers), idempotent writes, and all six
//! reaction shortNames.

use form_urlencoded::byte_serialize;
use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, GLOBAL_HOST, P1_HOST, QS_P1, msg};

const BASE: &str = "/v2026-07-18/collaboration/comments";
const CV: &str = "clientVersion=8.17.0";

fn pt_blocks(text: &str) -> Value {
    json!([{"_type": "block", "_key": "block-1", "children": [{"_type": "span", "text": text}]}])
}

fn enc(value: &str) -> String {
    byte_serialize(value.as_bytes()).collect()
}

async fn ok<'a>(
    env: &CollabEnv,
    (method, host, path): (&str, &str, &str),
    token: &str,
    body: impl Into<Option<&'a Value>>,
) -> Value {
    let (st, val) = env.req(method, host, path, Some(token), body).await;
    assert_eq!(st, StatusCode::OK, "{method} {path}: {val}");
    val
}

async fn ok_custom(
    env: &CollabEnv,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
) -> Value {
    let auth = format!("Bearer {token}");
    let headers = [("authorization", auth.as_str()), ("x-custom", "yes")];
    let res = match body {
        Some(v) => {
            env.server
                .send(method, GLOBAL_HOST, path, &headers, &v.to_string())
                .await
        }
        None => {
            env.server
                .request(method, GLOBAL_HOST, path, &headers)
                .await
        }
    };
    let parsed = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
    assert_eq!(res.status, StatusCode::OK, "{method} {path}: {parsed}");
    parsed
}

#[sqlx::test]
async fn large_get_query_post_fallback_and_projection(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;

    let seed = json!({"_id": "c-proj-1", "message": msg("Hit"), "target": {"documentId": "doc-1", "documentType": "article"}});
    let create = format!("{BASE}?{QS_P1}");
    ok(&env, ("POST", GLOBAL_HOST, &create), &admin, &seed).await;

    // 1. GET at the 11,263-byte URL threshold with tag and custom header.
    let (pre, suf) = (r#"*[_type == "sanity.comment" && title == ""#, r#""]"#);
    let pad = 11_263usize.saturating_sub(format!("?query={}", enc(&format!("{pre}{suf}"))).len());
    let get_q = format!("{pre}{}{suf}", "x".repeat(pad));
    let get_url = format!(
        "{BASE}/query?{QS_P1}&tag=comments.fetch&query={}",
        enc(&get_q)
    );
    assert_eq!(
        ok_custom(&env, "GET", &get_url, &admin, None).await["result"],
        json!([])
    );

    // 2. POST fallback at 11,264 bytes (`params: {}`) and 20 KiB POST with params.
    let post_url = format!("{BASE}/query?{QS_P1}");
    let post_q = format!("{pre}{}{suf}", "x".repeat(pad + 1));
    let empty_req = json!({"query": post_q, "params": {}});
    assert_eq!(
        ok(&env, ("POST", GLOBAL_HOST, &post_url), &admin, &empty_req).await["result"],
        json!([])
    );

    let huge_q = format!(
        r#"*[_type == "sanity.comment" && target.document._ref == $ref && title != "{}"]"#,
        "x".repeat(20_000)
    );
    let params_req = json!({"query": huge_q, "params": {"ref": "dataset:p1.d1:doc-1"}});
    let hit = ok(&env, ("POST", GLOBAL_HOST, &post_url), &admin, &params_req).await;
    assert_eq!(hit["result"][0]["_id"], json!("c-proj-1"));

    // 3. Projection query over GET with `$ref` param.
    let proj = r#"{"open": *[_type == "sanity.comment" && status == "open" && target.document._ref == $ref]._id}"#;
    let ref_p = enc(r#""dataset:p1.d1:doc-1""#);
    let proj_url = format!("{BASE}/query?{QS_P1}&%24ref={ref_p}&query={}", enc(proj));
    let body = ok(&env, ("GET", GLOBAL_HOST, &proj_url), &admin, None).await;
    assert_eq!(body["result"], json!({"open": ["c-proj-1"]}));
}

#[sqlx::test]
async fn patch_anchor_updates_clears_and_deprecated_range_variants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;

    let fv = pt_blocks("Hello World again");
    let doc = json!({"mutations": [{"create": {"_id": "doc-1", "_type": "article", "body": fv}}]});
    let mut_url = "/v2025-02-19/data/mutate/d1?visibility=sync";
    ok(&env, ("POST", P1_HOST, mut_url), &admin, &doc).await;

    let create_url = format!("{BASE}?{QS_P1}");
    let range = json!({"start": {"_key": "block-1", "offset": 6}, "end": {"_key": "block-1", "offset": 11}});
    for seed in [
        json!({"_id": "c-field", "message": msg("Field"), "target": {"documentId": "doc-1", "documentType": "article", "path": "body"}}),
        json!({"_id": "c-doc", "message": msg("Doc"), "target": {"documentId": "doc-1", "documentType": "article"}}),
        json!({"_id": "c-legacy", "message": msg("Legacy"), "target": {"documentId": "doc-1", "documentType": "article", "path": "body", "range": range, "fieldValue": fv}}),
    ] {
        ok(&env, ("POST", P1_HOST, &create_url), &admin, &seed).await;
    }

    let patch_url = format!("{BASE}/c-field?{QS_P1}");
    let anchor = json!({"type": "portable-text", "start": {"_key": "block-1", "offset": 0}, "end": {"_key": "block-1", "offset": 11}});
    let anchor_fv = json!({"type": "portable-text", "start": {"_key": "block-1", "offset": 0}, "end": {"_key": "block-1", "offset": 11}, "fieldValue": fv});
    for (body, want_sel) in [
        (json!({"anchor": anchor}), true),
        (json!({"anchor": anchor_fv}), true),
        (json!({"anchor": null}), false),
        (json!({"range": range}), true),
        (json!({"range": null}), false),
        (json!({"range": range, "fieldValue": fv}), true),
    ] {
        let patched = ok(&env, ("PATCH", P1_HOST, &patch_url), &admin, &body).await;
        let doc = &patched["results"][0]["document"];
        assert_eq!(doc["target"]["path"]["field"], json!("body"));
        assert_eq!(doc["target"]["path"].get("selection").is_some(), want_sel);
        assert_eq!(doc.get("contentSnapshot").is_some(), want_sel);
    }

    let doc_patch = format!("{BASE}/c-doc?{QS_P1}");
    ok(
        &env,
        ("PATCH", P1_HOST, &doc_patch),
        &admin,
        &json!({"anchor": null}),
    )
    .await;
}

async fn assert_all_six_reactions(env: &CollabEnv, admin: &str) {
    let short_names = [
        (":-1:", "%3A-1%3A"),
        (":+1:", "%3A%2B1%3A"),
        (":eyes:", "%3Aeyes%3A"),
        (":heart:", "%3Aheart%3A"),
        (":heavy_plus_sign:", "%3Aheavy_plus_sign%3A"),
        (":rocket:", "%3Arocket%3A"),
    ];
    for (i, (raw, encoded)) in short_names.iter().enumerate() {
        let add_url = format!(
            "{BASE}/c-opts/reactions?{QS_P1}&{CV}&tag=comments.react&transactionId=txn-ra-{i}"
        );
        let add_body = json!({"shortName": raw});
        let added = ok(env, ("POST", GLOBAL_HOST, &add_url), admin, &add_body).await;
        assert_eq!(added["transactionId"], json!(format!("txn-ra-{i}")));

        let del_url = format!(
            "{BASE}/c-opts/reactions/{encoded}?{QS_P1}&{CV}&tag=comments.unreact&transactionId=txn-rd-{i}"
        );
        let removed = ok(env, ("DELETE", GLOBAL_HOST, &del_url), admin, None).await;
        assert_eq!(removed["transactionId"], json!(format!("txn-rd-{i}")));
        assert_eq!(removed["results"][0]["document"]["reactions"], json!([]));
    }

    // Removing an absent reaction is idempotent and still returns the comment document.
    let miss = format!("{BASE}/c-opts/reactions/%3Aheart%3A?{QS_P1}");
    let idem = ok(env, ("DELETE", GLOBAL_HOST, &miss), admin, None).await;
    assert_eq!(idem["results"][0]["document"]["_id"], json!("c-opts"));
}

#[sqlx::test]
async fn write_options_idempotent_writes_and_all_reaction_short_names(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;

    let create_url = format!("{BASE}?{QS_P1}&{CV}&tag=comments.create&transactionId=txn-create");
    let body = json!({"_id": "c-opts", "message": msg("Options"), "target": {"documentId": "doc-1", "documentType": "article"}});
    let created = ok_custom(&env, "POST", &create_url, &admin, Some(&body)).await;
    assert_eq!(created["transactionId"], json!("txn-create"));

    let reply = json!({"_id": "r-opts", "parentCommentId": "c-opts", "message": msg("Reply")});
    let reply_url = format!("{BASE}?{QS_P1}&{CV}");
    ok(&env, ("POST", GLOBAL_HOST, &reply_url), &admin, &reply).await;

    // Status-only PATCH cascades to replies without lastEditedAt, and forwards transactionId.
    let patch_url =
        format!("{BASE}/c-opts?{QS_P1}&{CV}&tag=comments.update&transactionId=txn-patch");
    let resolved_body = json!({"status": "resolved"});
    let res = ok(
        &env,
        ("PATCH", GLOBAL_HOST, &patch_url),
        &admin,
        &resolved_body,
    )
    .await;
    assert_eq!(res["transactionId"], json!("txn-patch"));
    assert_eq!(res["results"].as_array().unwrap().len(), 2);
    assert!(res["results"][0]["document"].get("lastEditedAt").is_none());

    // Duplicate transactionId returns 409; idempotent status PATCH still returns the document.
    let (st, _) = env
        .req(
            "PATCH",
            GLOBAL_HOST,
            &patch_url,
            Some(&admin),
            &json!({"status": "open"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let idem_url = format!("{BASE}/c-opts?{QS_P1}&{CV}");
    let idem = ok(
        &env,
        ("PATCH", GLOBAL_HOST, &idem_url),
        &admin,
        &resolved_body,
    )
    .await;
    assert_eq!(idem["results"][0]["document"]["_id"], json!("c-opts"));

    assert_all_six_reactions(&env, &admin).await;

    // DELETE forwards transactionId both on hit (cascading to reply) and on miss (empty results).
    for (txn, want_len) in [("txn-del-1", 2usize), ("txn-del-miss", 0usize)] {
        let url = format!("{BASE}/c-opts?{QS_P1}&{CV}&tag=comments.delete&transactionId={txn}");
        let del = ok(&env, ("DELETE", GLOBAL_HOST, &url), &admin, None).await;
        assert_eq!(del["transactionId"], json!(txn));
        assert_eq!(del["results"].as_array().unwrap().len(), want_len);
    }
}
