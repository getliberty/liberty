//! The requests that carry the canary: a bearer token (right and wrong), a
//! document id and body, a GROQ query (valid and invalid) and its
//! `$params`, a listener's filter and the events it receives, an asset
//! upload's file name, a cookie, the dev-login path (right and wrong
//! secret) and a 300-byte `x-request-id`. Each request's status is
//! checked, so a refusal never leaves a path untested.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_api::telemetry::Telemetry;
use liberty_api::{CorsPolicy, DEV_PROVIDER};
use liberty_auth::{DevLogin, DevToken, DevTokenAuthenticator, LoginSecret, User};
use liberty_core::Limits;
use liberty_testkit::canary::{self, CANARY};
use liberty_testkit::{CapturingRecorder, TestServer};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::capture::Captured;
use crate::cdn::fixture::{Cdn, Setup, png};
use crate::data::lake::{HOST, store};

const STUDIO: &str = "http://localhost:3333";
/// Longer than a tailer needs after a commit (it is woken by `NOTIFY`).
const WAIT: Duration = Duration::from_secs(5);

fn login_secret() -> String {
    format!("{CANARY}-login-secret-0123456789")
}

/// A server with assets over a store holding `p1.d1`, signed in with a dev
/// token and a dev login that both carry the canary, recording into
/// `recorder`.
async fn server(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    recorder: Arc<CapturingRecorder>,
) -> Cdn {
    let token = DevToken::new(canary::token()).unwrap();
    let user = User::dev("u-dev", "Dev User", "dev@example.test", DEV_PROVIDER);
    let p1 = || "p1".parse().unwrap();
    let auth = Arc::new(DevTokenAuthenticator::new(
        &token,
        user,
        BTreeSet::from([p1()]),
    ));
    let login = DevLogin::new(token, &LoginSecret::new(login_secret()).unwrap());
    let state = Box::new(move |state: liberty_api::AppStateBuilder| {
        state
            .dev_login(Some(login))
            .cors(CorsPolicy::Allowlist(BTreeMap::from([(
                p1(),
                BTreeSet::from([STUDIO.parse::<liberty_core::Origin>().unwrap()]),
            )])))
            .telemetry(Telemetry::new(recorder, Limits::DEFAULT.telemetry))
    });
    let setup = Setup {
        auth,
        state,
        ..Setup::default()
    };
    Cdn::with(store(pool, connect, &[]).await, setup).await
}

/// Creates the canary document while a listener whose filter names it is
/// open, and checks the listener received it.
async fn write_and_listen(server: &TestServer) {
    let listen = format!(
        "/v2025-02-19/data/listen/d1?query=*%5B_id%3D%3D%22{CANARY}%22%5D&includeResult=true"
    );
    let mut stream = server.open_stream(HOST, &listen, &canary::headers()).await;
    assert_eq!(stream.status, StatusCode::OK);
    let welcome = stream.next_event(WAIT).await.unwrap();
    assert!(welcome.contains("welcome"), "{welcome}");
    let mutation = format!(
        r#"{{"mutations":[{{"create":{{"_id":"{CANARY}","_type":"post","title":"{CANARY}"}}}}]}}"#
    );
    let mutate = "/v2025-02-19/data/mutate/d1?returnIds=true";
    let created = server
        .send("POST", HOST, mutate, &canary::headers(), &mutation)
        .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    loop {
        let event = stream
            .next_event(WAIT)
            .await
            .expect("the listener receives the mutation");
        if event.contains("event: mutation") {
            assert!(
                event.contains(CANARY),
                "the event carries the document: {event}"
            );
            break;
        }
    }
}

/// Reads the canary document back: by id, by a valid query and its
/// `$param`, by a query sent with POST; and sends a query that does not parse, a
/// `$param` that is no JSON and a wrong bearer token.
async fn read(server: &TestServer) {
    let query = format!("/v2025-02-19/data/query/d1?query=*%5Btitle%3D%3D%22{CANARY}%22%5D");
    let wrong = format!("Bearer {CANARY}-not-a-token");
    let refused = server
        .request("GET", HOST, &query, &[("authorization", wrong.as_str())])
        .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    let cases = [
        (
            format!("{query}%5B_id%3D%3D%24id%5D&%24id=%22{CANARY}%22"),
            StatusCode::OK,
        ),
        (format!("/v2025-02-19/data/doc/d1/{CANARY}"), StatusCode::OK),
        (
            format!("/v2025-02-19/data/query/d1?query=*%5Btitle%3D%3D{CANARY}%28"),
            StatusCode::BAD_REQUEST,
        ),
        (format!("{query}&%24id={CANARY}"), StatusCode::BAD_REQUEST),
    ];
    for (path, status) in cases {
        let response = server.request("GET", HOST, &path, &canary::headers()).await;
        assert_eq!(response.status, status, "{path}: {:?}", response.body);
    }
    let body = format!(r#"{{"query":"*[_id == $id]{{title}}","params":{{"id":"{CANARY}"}}}}"#);
    let posted = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1",
            &canary::headers(),
            &body,
        )
        .await;
    assert_eq!(posted.status, StatusCode::OK, "{:?}", posted.body);
    assert!(
        String::from_utf8_lossy(&posted.body).contains(CANARY),
        "the query found the document"
    );
}

/// Uploads an image named after the canary, and logs in with the right and
/// a wrong secret.
async fn upload_and_log_in(server: &TestServer) {
    let upload = format!("/v2021-06-07/assets/images/d1?filename={CANARY}.png&title={CANARY}");
    let [bearer, cookie, request_id] = canary::headers();
    let image = [bearer, cookie, request_id, ("content-type", "image/png")];
    let uploaded = server.send("POST", HOST, &upload, &image, png(8, 6)).await;
    assert_eq!(uploaded.status, StatusCode::OK, "{:?}", uploaded.body);
    assert!(
        String::from_utf8_lossy(&uploaded.body).contains(CANARY),
        "the file name is kept"
    );

    let origin = "http%3A%2F%2Flocalhost%3A3333%2F";
    let wrong = format!("{CANARY}-wrong-secret-0123456789");
    for (secret, status) in [
        (login_secret(), StatusCode::FOUND),
        (wrong, StatusCode::NOT_FOUND),
    ] {
        let path = format!(
            "/v2026-11-24/auth/login/{DEV_PROVIDER}/{secret}?origin={origin}&projectId=p1&type=dual"
        );
        let login = server.request("GET", HOST, &path, &[cookie]).await;
        assert_eq!(login.status, status, "{path}");
    }
}

/// In this test database only, force PostgreSQL to quote a document
/// value in a real invalid-integer error (22P02). NOT VALID leaves the
/// earlier documents alone. The failed write must reach the API as a 500.
async fn database_failure(pool: PgPoolOptions, connect: PgConnectOptions, server: &TestServer) {
    let admin = pool.connect_with(connect).await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE public.documents ADD CONSTRAINT numeric_title
         CHECK ((body::jsonb ->> 'title')::integer IS NOT NULL) NOT VALID",
    )
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
    let mutation = serde_json::json!({"mutations": [
        {"create": {"_id": "invalid-title", "_type": "post", "title": CANARY}}
    ]});
    let response = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1",
            &canary::headers(),
            mutation.to_string(),
        )
        .await;
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.json()["message"], "Internal Server Error");
    assert!(!String::from_utf8_lossy(&response.body).contains(CANARY));
}

#[sqlx::test]
async fn telemetry_never_carries_content_or_secrets(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let captured = Captured::install();
    let cdn = server(pool.clone(), &connect, captured.recorder.clone()).await;
    write_and_listen(&cdn.server).await;
    read(&cdn.server).await;
    upload_and_log_in(&cdn.server).await;
    database_failure(pool, connect, &cdn.server).await;
    cdn.server.shutdown().await;
    captured.assert_no_canary();
    assert!(
        captured.traces.events().iter().any(|event| {
            event.target.starts_with("liberty_api::")
                && event.level == tracing::Level::ERROR
                && event.fields.get("error.type").map(String::as_str) == Some("22P02")
        }),
        "the API records the SQLSTATE of the failed mutation"
    );
}
