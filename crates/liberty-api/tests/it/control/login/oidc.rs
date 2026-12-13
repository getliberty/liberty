//! A local signed code exchange through the HTTP, session and store boundaries.

use http::StatusCode;
use liberty_auth::OidcProvider;
use liberty_auth::TestIssuer;
use liberty_core::AuthLimits;
use liberty_testkit::TestResponse;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::collections::HashMap;

use super::super::{
    auth::header,
    session::{HOST, PROJECT, STUDIO},
};
use super::harness::{ALICE_ID, LoginFixture, form_body};

const ISSUER: &str = "https://issuer.example";
const CALLBACK: &str = "https://localhost/v1/auth/callback/oidc";
const START: &str = "/v1/auth/login/oidc/p1";
const HTTPS: [(&str, &str); 2] = [
    ("x-forwarded-for", "203.0.113.8"),
    ("x-forwarded-proto", "https"),
];

fn params(query: &str) -> HashMap<String, String> {
    form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

fn provider() -> OidcProvider {
    TestIssuer::studio(ISSUER, CALLBACK, "alice").unwrap()
}

fn start_path(origin: &str, project: &str) -> String {
    let query = form_body(&[("origin", origin), ("type", "dual"), ("projectId", project)]);
    format!("{START}?{query}")
}

async fn begin(fx: &LoginFixture) -> (String, String) {
    let start = fx
        .server
        .request("GET", "localhost", &start_path(STUDIO, PROJECT), &HTTPS)
        .await;
    assert_eq!(start.status, StatusCode::SEE_OTHER);
    let cookie = header(&start, "set-cookie").unwrap();
    for attribute in ["Secure", "HttpOnly", "SameSite=Lax", "Path=/"] {
        assert!(cookie.split("; ").any(|part| part == attribute));
    }
    assert!(cookie.starts_with("__Host-"));
    assert!(!cookie.contains("Domain="));
    let redirect = header(&start, "location").unwrap();
    let query = params(
        redirect
            .strip_prefix("https://issuer.example/authorize?")
            .unwrap(),
    );
    assert_eq!(query["redirect_uri"], CALLBACK);
    let callback = format!(
        "/v1/auth/callback/oidc?state={}&code={}",
        query["state"], query["nonce"]
    );
    (callback, cookie.split_once(';').unwrap().0.to_owned())
}

async fn finish(fx: &LoginFixture, path: &str, cookie: &str) -> TestResponse {
    let response = fx
        .server
        .request(
            "GET",
            "localhost",
            path,
            &[HTTPS[0], HTTPS[1], ("cookie", cookie)],
        )
        .await;
    assert_eq!(
        header(&response, "cache-control").as_deref(),
        Some("no-store")
    );
    assert_eq!(
        header(&response, "referrer-policy").as_deref(),
        Some("no-referrer")
    );
    response
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn linked_studio_user_can_redeem_once_and_logout(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx =
        LoginFixture::with_provider(pool, connect, AuthLimits::DEFAULT, Some(provider())).await;
    fx.linked_user(ISSUER, "alice").await;
    let (path, cookie) = begin(&fx).await;
    let response = finish(&fx, &path, &cookie).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert!(
        header(&response, "set-cookie")
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        finish(&fx, &path, &cookie).await.status,
        StatusCode::UNAUTHORIZED
    );
    let redirect = header(&response, "location").unwrap();
    let sid = redirect.strip_prefix(&format!("{STUDIO}#sid=")).unwrap();
    let url = format!("/v1/auth/fetch?sid={sid}");
    let fetch = fx.server.get(HOST, &url).await;
    assert_eq!(fetch.status, StatusCode::OK);
    assert_eq!(
        fx.server.get(HOST, &url).await.status,
        StatusCode::UNAUTHORIZED
    );
    let token = format!("Bearer {}", fetch.json()["token"].as_str().unwrap());
    let auth = [("authorization", token.as_str())];
    let id = || fx.server.request("GET", HOST, "/v1/auth/id", &auth);
    assert_eq!(id().await.status, StatusCode::OK);
    assert!(
        fx.server
            .request("POST", HOST, "/v1/auth/logout", &auth)
            .await
            .status
            .is_success()
    );
    assert_eq!(id().await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn only_project_discovery_advertises_the_fixed_global_start(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx =
        LoginFixture::with_provider(pool, connect, AuthLimits::DEFAULT, Some(provider())).await;
    for (host, expected) in [
        (HOST, Some(format!("https://localhost{START}"))),
        ("localhost", None),
    ] {
        let discovery = fx
            .server
            .request("GET", host, "/v1/auth/providers", &HTTPS)
            .await
            .json();
        let entry = discovery["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "oidc");
        assert_eq!(
            entry.and_then(|item| item["url"].as_str()),
            expected.as_deref()
        );
    }
    for path in [
        start_path("https://unlisted.example", PROJECT),
        start_path(STUDIO, "p2"),
        format!("{START}?origin=http://localhost:3333&type=token"),
    ] {
        assert_eq!(
            fx.server
                .request("GET", "localhost", &path, &HTTPS)
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    for (host, status) in [
        ("localhost:443", StatusCode::SEE_OTHER),
        ("localhost:8443", StatusCode::NOT_FOUND),
    ] {
        let path = format!("{START}?origin={STUDIO}/desk/book&type=token&withSid=true");
        assert_eq!(
            fx.server.request("GET", host, &path, &HTTPS).await.status,
            status
        );
    }
    let valid = start_path(STUDIO, PROJECT);
    assert_eq!(
        fx.server.get("localhost", &valid).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.server.request("GET", HOST, &valid, &HTTPS).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cancellation_wrong_browser_and_lost_membership_issue_no_session(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = sqlx::PgPool::connect_with(connect.clone()).await.unwrap();
    let fx =
        LoginFixture::with_provider(pool, connect, AuthLimits::DEFAULT, Some(provider())).await;
    fx.linked_user(ISSUER, "alice").await;
    let (path, cookie) = begin(&fx).await;
    let cancelled = format!(
        "{}&error=access_denied",
        path.split_once("&code=").unwrap().0
    );
    for attempt in [&cancelled, &path] {
        assert_eq!(
            finish(&fx, attempt, &cookie).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let (path, cookie) = begin(&fx).await;
    let other = format!("{}=different", cookie.split_once('=').unwrap().0);
    assert_eq!(
        finish(&fx, &path, &other).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        finish(&fx, &path, &cookie).await.status,
        StatusCode::UNAUTHORIZED
    );
    let (path, cookie) = begin(&fx).await;
    let removed = fx
        .store
        .access()
        .memberships()
        .remove(&PROJECT.parse().unwrap(), &ALICE_ID.parse().unwrap())
        .await
        .unwrap();
    assert!(removed);
    let res = finish(&fx, &path, &cookie).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert!(!String::from_utf8_lossy(&res.body).contains("password"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.sessions")
            .fetch_one(&raw)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn disabled_provider_has_no_start_or_callback(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    for path in [
        start_path(STUDIO, PROJECT),
        "/v1/auth/callback/oidc?state=unknown&code=secret".into(),
    ] {
        let res = fx.server.request("GET", "localhost", &path, &HTTPS).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert!(header(&res, "set-cookie").is_none());
    }
}

#[tokio::test]
async fn refuses_a_callback_outside_the_served_global_host() {
    use liberty_api::{AppStateError, HostConfig, PasswordLogin};
    use liberty_auth::SessionAuthenticator;
    let limits = AuthLimits::DEFAULT;
    let store = liberty_testkit::offline_state().store().clone();
    let sessions = std::sync::Arc::new(SessionAuthenticator::new(store.clone(), &limits));
    let login = PasswordLogin::new(sessions, limits)
        .unwrap()
        .with_oidc(provider());
    let app = liberty_testkit::builder_with_store(store)
        .hosts(HostConfig::new(["other.example"]).unwrap())
        .password_login(Some(login))
        .build();
    assert!(matches!(app, Err(AppStateError::OidcCallback)));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn parallel_studio_tabs_complete_independently(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx =
        LoginFixture::with_provider(pool, connect, AuthLimits::DEFAULT, Some(provider())).await;
    fx.linked_user(ISSUER, "alice").await;
    let (first, left) = begin(&fx).await;
    let (second, right) = begin(&fx).await;
    let name = |pair: &String| pair.split_once('=').unwrap().0.to_owned();
    assert_ne!(name(&left), name(&right));
    let res = finish(&fx, &second, &format!("{left}; {right}")).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(name(&header(&res, "set-cookie").unwrap()), name(&right));
    assert_eq!(
        finish(&fx, &first, &left).await.status,
        StatusCode::SEE_OTHER
    );
}
