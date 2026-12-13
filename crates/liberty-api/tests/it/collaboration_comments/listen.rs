//! Studio v7 zero-config readiness fields, lazy read-only query behaviour,
//! GROQ query compatibility, and live SSE listen streams.

use http::StatusCode;
use liberty_auth::RobotToken;
use liberty_core::ProjectId;
use liberty_store::DEFAULT_ORGANIZATION;
use liberty_testkit::seed_robot_token;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, GLOBAL_HOST, P1_HOST, QS_P1, msg, next_event_named};

#[sqlx::test]
async fn studio_v7_query_listen_and_zero_config_fields(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;

    // 1. Read-only query before any comment exists does NOT write to collaboration_stores.
    assert!(
        env.store
            .collaboration()
            .find(&DEFAULT_ORGANIZATION)
            .await
            .unwrap()
            .is_none()
    );
    let (st, empty_q) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*[_type+%3D%3D+%22sanity.comment%22]"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{empty_q}");
    assert_eq!(empty_q["result"], json!([]));
    assert!(
        env.store
            .collaboration()
            .find(&DEFAULT_ORGANIZATION)
            .await
            .unwrap()
            .is_none(),
        "read-only query must not insert a collaboration_stores row"
    );

    // 2. Zero-config Studio v7 readiness: GET /projects/{id} has organizationId,
    // /users/me & /users/{id} have sanityUserId.
    let (st, proj) = env
        .req(
            "GET",
            P1_HOST,
            "/v2025-02-19/projects/p1",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(proj["organizationId"], json!("default"));

    let (st, me) = env
        .req("GET", P1_HOST, "/v2025-02-19/users/me", Some(&admin), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me["sanityUserId"], json!("alice"));

    let (st, by_id) = env
        .req(
            "GET",
            P1_HOST,
            "/v2025-02-19/users/alice",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(by_id["sanityUserId"], json!("alice"));

    // 3. Open Studio v7's exact SSE listener filter before creating a comment.
    let auth_header = format!("Bearer {admin}");
    let listen_url = format!(
        "/v2026-07-18/collaboration/comments/listen?{QS_P1}&query=*[_type+%3D%3D+%22sanity.comment%22+%26%26+string%3A%3AstartsWith(target.document._ref%2C+%24resourcePrefix)]&%24resourcePrefix=%22dataset%3Ap1.d1%3A%22&includeResult=true&visibility=query&tag=comments-store"
    );
    let mut stream = env
        .server
        .open_stream(P1_HOST, &listen_url, &[("authorization", &auth_header)])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert!(next_event_named(&mut stream, "welcome").await.is_some());

    // Create a comment -> listener receives real `mutation` event with `result`.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&admin),
            &json!({
                "_id": "live-c1",
                "message": msg("Real-time comment"),
                "target": {"documentId": "drafts.doc-9", "documentType": "article", "path": "title"}
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let evt = next_event_named(&mut stream, "mutation")
        .await
        .expect("expected live mutation event");
    assert_eq!(evt["documentId"], json!("live-c1"));
    assert_eq!(evt["transition"], json!("appear"));
    assert_eq!(evt["result"]["_type"], json!("sanity.comment"));

    // 4. Run Studio v7's exact `buildCommentsQuery` over both POST (global) and GET (project).
    let studio_query = r#"*[_type == "sanity.comment" && target.document._ref == $gdr && defined(target.path.field) && target.sourceDocumentId in [$publishedDocumentId, $draftDocumentId]] { _createdAt, _id, _rev, _type, _system, contentSnapshot, context, lastEditedAt, message, parentCommentId, reactions, status, target, threadId } | order(_createdAt desc)"#;
    let (st, post_res) = env
        .req(
            "POST",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}"),
            Some(&admin),
            &json!({
                "query": studio_query,
                "params": {
                    "gdr": "dataset:p1.d1:doc-9",
                    "publishedDocumentId": "doc-9",
                    "draftDocumentId": "drafts.doc-9"
                }
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{post_res}");
    assert_eq!(post_res["result"].as_array().unwrap().len(), 1);
    assert_eq!(post_res["result"][0]["_id"], json!("live-c1"));

    let (st, get_res) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*[_type+%3D%3D+%22sanity.comment%22]._id"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{get_res}");
    assert_eq!(get_res["result"], json!(["live-c1"]));
}

#[sqlx::test]
async fn global_host_listener_ends_when_robot_token_is_rotated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1: ProjectId = "p1".parse().unwrap();
    let (robot, token) = seed_robot_token(&env.store, &p1, "viewer", "ci-comments").await;

    let auth_header = format!("Bearer {}", token.expose());
    let listen_url = format!(
        "/v2026-07-18/collaboration/comments/listen?{QS_P1}&query=*[_type+%3D%3D+%22sanity.comment%22]&includeResult=true&effectFormat=mendoza&enableResume=true&visibility=query&tag=comments.listen"
    );
    let mut stream = env
        .server
        .open_stream(
            GLOBAL_HOST,
            &listen_url,
            &[("authorization", &auth_header), ("x-custom", "yes")],
        )
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert!(next_event_named(&mut stream, "welcome").await.is_some());

    // Rotating the robot token must terminate the open global-host SSE stream
    // with a 401 channelError, matching project-host listeners.
    let rotated = RobotToken::generate();
    assert!(
        env.store
            .access()
            .robots()
            .rotate_digest(&robot, &rotated.sha256())
            .await
            .unwrap()
    );
    assert!(env.generations.revalidate().await.unwrap().moved > 0);
    let err = next_event_named(&mut stream, "channelError")
        .await
        .expect("global-host listener must emit channelError after token rotation");
    assert_eq!(err["statusCode"], json!(401), "{err}");
    assert!(
        stream.next_event(super::harness::WAIT).await.is_none(),
        "stream must end after channelError"
    );
}
