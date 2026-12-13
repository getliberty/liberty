//! Authorization, scope validation, viewer permission limits, project robot
//! tokens on the global host, and write-only custom role enforcement.

use std::time::Duration;

use http::StatusCode;
use liberty_core::ProjectId;
use liberty_testkit::seed_robot_token;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, GLOBAL_HOST, P1_HOST, QS_P1, QS_P2, msg, next_event_named};

#[sqlx::test]
async fn authz_scope_validation_viewer_limits_and_robot_tokens(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1_admin = env
        .create_session("p1-admin", &[("p1", "administrator")])
        .await;
    let p1_viewer = env.create_session("p1-viewer", &[("p1", "viewer")]).await;

    sqlx::query("INSERT INTO organizations (organization_id, name) VALUES ('other-org', 'Other')")
        .execute(&env.pool)
        .await
        .unwrap();

    // 1. Anonymous -> 401.
    let (st, _) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*"),
            None,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Unsupported resourceType -> 400 Boom.
    let (st, body) = env
        .req(
            "GET",
            GLOBAL_HOST,
            "/v2026-07-18/collaboration/comments/query?organizationId=default&resourceType=canvas&resourceId=c1&query=*",
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");

    // 3. Wrong organizationId -> 403 Boom.
    let (st, _) = env
        .req(
            "GET",
            P1_HOST,
            "/v2026-07-18/collaboration/comments/query?organizationId=other-org&resourceType=dataset&resourceId=p1.d1&query=*",
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Host-vs-resourceId mismatch -> 400 Boom.
    let (st, _) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P2}&query=*"),
            Some(&p1_admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Non-author viewer CANNOT edit message or delete another user's comment (403), CAN toggle status.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&p1_admin),
            &json!({"_id": "p1-c1", "message": msg("P1 secret"), "target": {"documentId": "doc-a", "documentType": "post"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let c1_path = format!("/v2026-07-18/collaboration/comments/p1-c1?{QS_P1}");
    let (st, _) = env
        .req(
            "PATCH",
            P1_HOST,
            &c1_path,
            Some(&p1_viewer),
            &json!({"message": msg("Hijack")}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = env
        .req("DELETE", P1_HOST, &c1_path, Some(&p1_viewer), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, resolved_by_viewer) = env
        .req(
            "PATCH",
            P1_HOST,
            &c1_path,
            Some(&p1_viewer),
            &json!({"status": "resolved"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{resolved_by_viewer}");
    assert_eq!(
        resolved_by_viewer["results"][0]["document"]["status"],
        json!("resolved")
    );

    // 6. Project robot token for p1 works on GLOBAL_HOST for p1.d1 and is refused for p2.d1.
    let p1_id: ProjectId = "p1".parse().unwrap();
    let (_, bot) = seed_robot_token(&env.store, &p1_id, "editor", "ci-bot").await;
    let bot_tok = bot.expose().to_owned();

    let (st, bot_created) = env
        .req(
            "POST",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&bot_tok),
            &json!({
                "_id": "bot-c1",
                "message": msg("Created by project robot token on global host"),
                "target": {"documentId": "doc-bot", "documentType": "article", "path": "body"}
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{bot_created}");

    let (st, bot_q) = env
        .req(
            "GET",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*[_id+%3D%3D+%22bot-c1%22]._id"),
            Some(&bot_tok),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{bot_q}");
    assert_eq!(bot_q["result"], json!(["bot-c1"]));

    let (st, _) = env
        .req(
            "GET",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P2}&query=*._id"),
            Some(&bot_tok),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn write_only_custom_role_cannot_read_listen_or_mutate_comments(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1_admin = env
        .create_session("admin-1", &[("p1", "administrator")])
        .await;
    env.create_role(
        "p1",
        "write-only",
        r#"[{"filter":"_id in path(\"**\")","permissions":["create","update"]}]"#,
    )
    .await;
    let write_only = env.create_session("wo-user", &[("p1", "write-only")]).await;

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&p1_admin),
            &json!({
                "_id": "bot-c1",
                "message": msg("Seeded comment"),
                "target": {"documentId": "doc-bot", "documentType": "article", "path": "body"}
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, wo_q) = env
        .req(
            "GET",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=*._id"),
            Some(&write_only),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{wo_q}");
    assert_eq!(wo_q["result"], json!([]));

    // Write-only role's listener receives zero events when a p1 comment is written.
    let wo_auth = format!("Bearer {write_only}");
    let mut wo_stream = env
        .server
        .open_stream(
            P1_HOST,
            &format!(
                "/v2026-07-18/collaboration/comments/listen?{QS_P1}&query=*&includeResult=true"
            ),
            &[("authorization", &wo_auth)],
        )
        .await;
    assert!(next_event_named(&mut wo_stream, "welcome").await.is_some());
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&p1_admin),
            &json!({
                "_id": "admin-hidden-from-wo",
                "message": msg("Admin comment"),
                "target": {"documentId": "doc-bot", "documentType": "article"}
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let leaked = tokio::time::timeout(
        Duration::from_millis(250),
        next_event_named(&mut wo_stream, "mutation"),
    )
    .await;
    assert!(
        leaked.is_err(),
        "write-only role must never receive mutation events: {leaked:?}"
    );

    // Every write/reply/reaction/patch returns 403.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&write_only),
            &json!({"message": msg("Denied"), "target": {"documentId": "doc-bot", "documentType": "article"}}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&write_only),
            &json!({"parentCommentId": "bot-c1", "message": msg("Reply denied")}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/bot-c1/reactions?{QS_P1}"),
            Some(&write_only),
            &json!({"shortName": ":heart:"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/bot-c1?{QS_P1}"),
            Some(&write_only),
            &json!({"status": "resolved"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
