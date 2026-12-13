//! Tenant isolation audit tests: cross-project isolation in the same org
//! (query, listen, mutations, caller-supplied `_id` collisions), V1 vs V2
//! storage isolation, and prefix-colliding dataset names (`p1.d1-comments` vs `p1.d1`).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{
    CollabEnv, GLOBAL_HOST, P1_HOST, P2_HOST, QS_P1, QS_P2, msg, next_event_named,
};

#[sqlx::test]
async fn cross_project_isolation_and_id_collision_within_same_org(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1_admin = env
        .create_session("p1-admin", &[("p1", "administrator")])
        .await;
    let p2_admin = env
        .create_session("p2-admin", &[("p2", "administrator")])
        .await;
    let p1_post = format!("/v2026-07-18/collaboration/comments?{QS_P1}");
    let p2_post = format!("/v2026-07-18/collaboration/comments?{QS_P2}");

    // 1. Seed p1-c1, open broad `*` listener for p1_admin BEFORE p2_admin writes p2-c1.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &p1_post,
            Some(&p1_admin),
            &json!({"_id": "p1-c1", "message": msg("P1 secret"), "target": {"documentId": "doc-a", "documentType": "post"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let p1_auth = format!("Bearer {p1_admin}");
    let mut p1_stream = env
        .server
        .open_stream(
            P1_HOST,
            &format!(
                "/v2026-07-18/collaboration/comments/listen?{QS_P1}&query=*&includeResult=true"
            ),
            &[("authorization", &p1_auth)],
        )
        .await;
    assert!(next_event_named(&mut p1_stream, "welcome").await.is_some());

    let (st, _) = env
        .req(
            "POST",
            P2_HOST,
            &p2_post,
            Some(&p2_admin),
            &json!({"_id": "p2-c1", "message": msg("P2 top secret"), "target": {"documentId": "doc-b", "documentType": "post"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // p1_admin querying `*[_type == "sanity.comment"]` NEVER sees p2-c1.
    let (st, q_p1) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*[_type+%3D%3D+%22sanity.comment%22]._id"),
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(q_p1["result"], json!(["p1-c1"]));

    // p1_admin's `*` listener NEVER receives p2-c1.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &p1_post,
            Some(&p1_admin),
            &json!({"_id": "p1-c2", "message": msg("P1 second"), "target": {"documentId": "doc-a", "documentType": "post"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    loop {
        let evt = next_event_named(&mut p1_stream, "mutation")
            .await
            .expect("expected p1-c2 event");
        let id = evt["documentId"].as_str().unwrap();
        assert_ne!(id, "p2-c1", "p2 event leaked into p1 stream!");
        if id == "p1-c2" {
            break;
        }
    }

    // 2. p1_admin CANNOT access p2 on global host OR patch/react/reply/delete p2-c1 through p1!
    let p2_c1_via_p1 = format!("/v2026-07-18/collaboration/comments/p2-c1?{QS_P1}");
    let (st, _) = env
        .req(
            "GET",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P2}&query=*"),
            Some(&p1_admin),
            None,
        )
        .await;
    // Signed in, but no role in p2: refused as a signed-in caller without
    // access (owner decisions F6).
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = env
        .req(
            "PATCH",
            P1_HOST,
            &p2_c1_via_p1,
            Some(&p1_admin),
            &json!({"status": "resolved"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/p2-c1/reactions?{QS_P1}"),
            Some(&p1_admin),
            &json!({"shortName": ":heart:"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &p1_post,
            Some(&p1_admin),
            &json!({"parentCommentId": "p2-c1", "message": msg("Cross-project reply")}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, del_p2_from_p1) = env
        .req("DELETE", P1_HOST, &p2_c1_via_p1, Some(&p1_admin), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_p2_from_p1["results"], json!([]));
    let (st, p2_check) = env
        .req(
            "GET",
            P2_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P2}&query=*[_type+%3D%3D+%22sanity.comment%22]._id"),
            Some(&p2_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p2_check["result"], json!(["p2-c1"]));

    // 3. Caller-supplied `_id` colliding with a foreign-project comment -> 409 Boom, zero overwrite!
    let (st, _) = env
        .req(
            "POST",
            P2_HOST,
            &p2_post,
            Some(&p2_admin),
            &json!({"_id": "shared-id-collision", "message": msg("Original P2 message"), "target": {"documentId": "p2-doc", "documentType": "article"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, conflict) = env
        .req(
            "POST",
            P1_HOST,
            &p1_post,
            Some(&p1_admin),
            &json!({"_id": "shared-id-collision", "message": msg("Attempted P1 overwrite"), "target": {"documentId": "p1-doc", "documentType": "article"}}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["statusCode"], json!(409));
    assert_eq!(conflict["error"], json!("Conflict"));

    let (st, p2_after) = env
        .req(
            "GET",
            P2_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P2}&query=*[_id+%3D%3D+%22shared-id-collision%22][0]"),
            Some(&p2_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p2_after}");
    assert_eq!(
        p2_after["result"]["message"][0]["children"][0]["text"],
        json!("Original P2 message")
    );
}

#[sqlx::test]
async fn v1_addon_and_prefix_colliding_datasets_stay_isolated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1_admin = env
        .create_session("p1-admin", &[("p1", "administrator")])
        .await;

    // 1. V1 (<ds>-comments addon) and V2 (collaboration_stores) are 100% isolated.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            "/v2025-02-19/comments/d1/setup",
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            "/v2025-02-19/data/mutate/d1-comments?visibility=sync",
            Some(&p1_admin),
            &json!({"mutations": [{"create": {"_id": "v1-comment", "_type": "comment", "message": []}}]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v1_q) = env
        .req(
            "GET",
            P1_HOST,
            "/v2025-02-19/data/query/d1-comments?query=*._id",
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v1_q["result"], json!(["v1-comment"]));

    let qs_addon = "organizationId=default&resourceType=dataset&resourceId=p1.d1-comments";
    let (st, v2_addon_q) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{qs_addon}&query=*._id"),
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v2_addon_q["result"], json!([]));

    // 2. Prefix-colliding dataset names (`p1.d1-comments` vs `p1.d1`) stay strictly isolated.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{qs_addon}"),
            Some(&p1_admin),
            &json!({
                "_id": "addon-v2-c1",
                "message": msg("Task comment on d1-comments"),
                "target": {"documentId": "task-1", "documentType": "tasks.task"}
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, d1_ids) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*._id"),
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let ids = d1_ids["result"].as_array().unwrap();
    assert!(
        !ids.iter().any(|v| v == "addon-v2-c1"),
        "p1.d1-comments comment leaked into p1.d1 query: {ids:?}"
    );
}
