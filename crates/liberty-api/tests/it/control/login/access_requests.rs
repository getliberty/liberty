//! Studio's access requests over HTTP, with Studio's own paths, versions,
//! hosts and bodies (`RequestPermissionDialog.tsx`,
//! `useRoleRequestsStatus.tsx`, `@sanity/access-ui` `accessRequests.ts`):
//! a viewer asking to edit, a non-member asking for access, and everyone
//! else refused.

use http::StatusCode;
use liberty_auth::SessionToken;
use liberty_core::{AuthLimits, Timestamp, UserId};
use liberty_store::NewSession;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::session::HOST;
use super::harness::{
    ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, BOB_EMAIL, BOB_ID, BOB_PASSWORD, LoginFixture,
};

const GLOBAL: &str = "localhost";
const MINE: &str = "/v2024-07-01/access/requests/me";
const ASK_TO_EDIT: &str = "/v2024-09-26/access/project/p1/requests";
const REQUEST_ACCESS: &str = "/v2024-07-01/access/project/p1/requests";
const STATE: &str = "/v2024-07-01/access/project/p1/requests/state?returnQuery=origin%3Dhttp%253A%252F%252Flocalhost%253A3333";

/// Signs `email` in through Studio's password login (members only, on a
/// project host) and answers its `Authorization` header.
async fn bearer(fx: &LoginFixture, email: &str, password: &str) -> String {
    format!("Bearer {}", fx.login_and_fetch_token(email, password).await)
}

/// A session of `user` as any login would issue it (project-host login
/// admits non-members too), minted directly.
async fn session_of(fx: &LoginFixture, user: &str) -> String {
    let user: UserId = user.parse().unwrap();
    let token = SessionToken::generate();
    let expires_at = time::OffsetDateTime::now_utc() + time::Duration::HOUR;
    let session = NewSession {
        user: &user,
        token_sha256: &token.sha256(),
        expires_at: Timestamp::try_from(expires_at).unwrap(),
    };
    fx.store.access().sessions().create(session).await.unwrap();
    format!("Bearer {}", token.expose())
}

async fn call(
    fx: &LoginFixture,
    method: &str,
    host: &str,
    path: &str,
    auth: &str,
    body: &str,
) -> (StatusCode, Value) {
    let headers = [
        ("authorization", auth),
        ("content-type", "application/json"),
    ];
    let reply = fx.server.send(method, host, path, &headers, body).await;
    let value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    (reply.status, value)
}

/// The fields every request answer carries, with the variable ones checked
/// and removed.
fn fixed_fields(mut request: Value) -> Value {
    let object = request.as_object_mut().unwrap();
    for key in ["id", "createdAt", "updatedAt"] {
        let value = object
            .remove(key)
            .unwrap_or_else(|| panic!("{key} in {object:?}"));
        assert!(value.as_str().is_some_and(|text| !text.is_empty()), "{key}");
    }
    request
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn access_requests_from_a_viewer_session_ask_to_edit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "viewer").await;
    let auth = bearer(&fx, ALICE_EMAIL, ALICE_PASSWORD).await;
    assert_eq!(
        call(&fx, "GET", HOST, MINE, &auth, "").await,
        (StatusCode::OK, json!([]))
    );

    let body = r#"{"note":"please","requestUrl":"http://localhost:3333/desk","requestedRole":"editor","type":"role"}"#;
    let (status, created) = call(&fx, "POST", HOST, ASK_TO_EDIT, &auth, body).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let expected = json!({
        "status": "pending", "resourceId": "p1", "resourceType": "project",
        "updatedByUserId": ALICE_ID, "requestedByUserId": ALICE_ID,
        "requestedRole": "editor", "type": "role", "note": "please"
    });
    assert_eq!(fixed_fields(created.clone()), expected);

    let (status, again) = call(&fx, "POST", HOST, ASK_TO_EDIT, &auth, body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(again["statusCode"], 409);
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .contains("pending request"),
        "{again}"
    );

    let (status, mine) = call(&fx, "GET", GLOBAL, MINE, &auth, "").await;
    assert_eq!(
        (status, mine.as_array().map(Vec::len)),
        (StatusCode::OK, Some(1))
    );
    assert_eq!(mine[0], created);
    let state = call(&fx, "GET", HOST, STATE, &auth, "").await;
    assert_eq!(state, (StatusCode::OK, json!({"state": "already-member"})));
    let access = r#"{"requestUrl":"http://localhost:3333/","type":"access"}"#;
    let (status, member) = call(&fx, "POST", HOST, REQUEST_ACCESS, &auth, access).await;
    assert_eq!(status, StatusCode::CONFLICT, "{member}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn access_requests_from_a_non_member_request_access(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    let auth = session_of(&fx, BOB_ID).await;
    let eligible = (StatusCode::OK, json!({"state": "eligible"}));
    assert_eq!(call(&fx, "GET", HOST, STATE, &auth, "").await, eligible);
    assert_eq!(call(&fx, "GET", GLOBAL, STATE, &auth, "").await, eligible);

    let body = r#"{"requestUrl":"http://localhost:3333/","type":"access"}"#;
    let (status, created) = call(&fx, "POST", HOST, REQUEST_ACCESS, &auth, body).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let expected = json!({
        "status": "pending", "resourceId": "p1", "resourceType": "project",
        "updatedByUserId": BOB_ID, "requestedByUserId": BOB_ID, "type": "access"
    });
    assert_eq!(fixed_fields(created), expected);
    let pending = (StatusCode::OK, json!({"state": "pending"}));
    assert_eq!(call(&fx, "GET", HOST, STATE, &auth, "").await, pending);

    let absent = "/v2024-07-01/access/project/absent/requests/state";
    let gone = (StatusCode::OK, json!({"state": "resource-not-available"}));
    assert_eq!(call(&fx, "GET", GLOBAL, absent, &auth, "").await, gone);
    let long = format!(r#"{{"note":"{}","type":"access"}}"#, "n".repeat(151));
    let other = "/v2024-07-01/access/project/p2/requests";
    let (status, _) = call(&fx, "POST", GLOBAL, other, &auth, &long).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&fx, "POST", HOST, other, &auth, body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the host names p1");
    for (host, path) in [
        // On a project host, the path names that project.
        (HOST, format!("{other}/state")),
        (HOST, absent.to_owned()),
        // Organizations take no requests.
        (
            GLOBAL,
            "/v2024-07-01/access/organization/default/requests/state".to_owned(),
        ),
    ] {
        let (status, _) = call(&fx, "GET", host, &path, &auth, "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host} {path}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn access_requests_need_a_signed_in_user(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let body = r#"{"type":"access"}"#;
    for (method, path) in [("GET", MINE), ("GET", STATE), ("POST", REQUEST_ACCESS)] {
        let reply = fx
            .server
            .send(
                method,
                HOST,
                path,
                &[("content-type", "application/json")],
                body,
            )
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let bad = [("authorization", "Bearer not-a-session")];
        let reply = fx.server.send(method, HOST, path, &bad, body).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}
