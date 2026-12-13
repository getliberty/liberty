//! The dev login: its secret, and the sid's origin and lifetime rules.

use http::StatusCode;
use liberty_api::{CorsPolicy, DEV_PROVIDER, TrustedProxies};
use std::sync::{Arc, Mutex};

use liberty_testkit::{TestResponse, spawn_server};
use serde_json::json;

use super::auth::{header, server};
use super::session::{self, HOST, LOGIN_SECRET, STUDIO, TOKEN};

/// The provider URL path's version prefix (what `/auth/providers` lists,
/// followed by `DEV_PROVIDER`).
const PROVIDER_PREFIX: &str = "/v2026-11-24/auth/login/";

#[tokio::test]
async fn provider_urls_follow_https_only_on_an_admitted_proxy_hop() {
    let proxy = spawn_server(
        session::offline_builder()
            .trusted_proxies(TrustedProxies::new(["127.0.0.1".parse().unwrap()]))
            .build()
            .unwrap(),
    )
    .await;
    let direct = server().await;
    let from = ("x-forwarded-for", "203.0.113.8");
    let https = ("x-forwarded-proto", "https");
    let host = ("x-forwarded-host", "other.example.test");
    for (server, headers, scheme) in [
        (&direct, vec![from, https], "http"),
        (&proxy, vec![from, https, host], "https"),
        (&proxy, vec![from, https, https], "http"),
        (
            &proxy,
            vec![from, ("x-forwarded-proto", "https,http")],
            "http",
        ),
        (&proxy, vec![("x-forwarded-for", "invalid"), https], "http"),
        (&proxy, vec![https], "http"),
        (&proxy, vec![from], "http"),
    ] {
        let response = server
            .request("GET", HOST, "/v2026-11-24/auth/providers", &headers)
            .await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(
            response.json()["providers"][0]["url"],
            format!("{scheme}://{HOST}{PROVIDER_PREFIX}{DEV_PROVIDER}"),
            "{headers:?}"
        );
    }
}

/// A login with `secret` as the last path segment (`None`: the bare
/// provider URL).
fn login_with(secret: Option<&str>, origin: &str) -> String {
    let segment = secret.map_or_else(String::new, |secret| format!("/{secret}"));
    format!("{PROVIDER_PREFIX}{DEV_PROVIDER}{segment}?origin={origin}&projectId=p1&type=dual")
}

/// A login with the right secret.
fn login_path(origin: &str) -> String {
    login_with(Some(LOGIN_SECRET), origin)
}

const ORIGIN: &str = "http%3A%2F%2Flocalhost%3A3333%2F";

/// Security: the sid only ever goes to an origin the project allowlists.
#[tokio::test]
async fn dev_login_rejects_foreign_origin() {
    let server = server().await;
    for origin in [
        "http%3A%2F%2Fevil.test%2F",
        "http%3A%2F%2Flocalhost%3A3333%40evil.test%2F",
        "http%3A%2F%2Flocalhost%3A3333%2F%23x",
        "javascript%3Aalert(1)",
    ] {
        let response = server.get(HOST, &login_path(origin)).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{origin}");
        assert_eq!(header(&response, "location"), None, "{origin}");
    }
    // The global host has no project allowlist.
    let global = server
        .get("localhost", &login_path("http%3A%2F%2Flocalhost%3A3333%2F"))
        .await;
    assert_eq!(global.status, StatusCode::BAD_REQUEST);
    assert_eq!(header(&global, "location"), None);
}

/// Security: `DevPermissive` CORS lists no origin, so it opens no login.
#[tokio::test]
async fn dev_login_needs_an_explicit_allowlist() {
    let server = spawn_server(
        session::offline_builder()
            .cors(CorsPolicy::DevPermissive)
            .build()
            .unwrap(),
    )
    .await;
    let response = server
        .get(HOST, &login_path("http%3A%2F%2Flocalhost%3A3333%2F"))
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dev_login_sid_is_single_use_and_expires() {
    let server = server().await;
    let login = server
        .get(HOST, &login_path("http%3A%2F%2Flocalhost%3A3333%2Fstudio"))
        .await;
    assert_eq!(login.status, StatusCode::FOUND);
    let location = header(&login, "location").unwrap();
    let sid = location
        .strip_prefix("http://localhost:3333/studio#sid=")
        .unwrap_or_else(|| panic!("{location}"));

    let fetch = format!("/v2026-11-24/auth/fetch?sid={sid}");
    let first = server
        .request("GET", HOST, &fetch, &[("origin", STUDIO)])
        .await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.json(), json!({"token": TOKEN}));
    assert_eq!(
        header(&first, "access-control-allow-credentials").as_deref(),
        Some("true")
    );

    let again = server.get(HOST, &fetch).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
    let unknown = server.get(HOST, "/v2026-11-24/auth/fetch?sid=0000").await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    // Expiry is `liberty-auth`'s unit test (`SID_TTL`, injected clock).
}

/// Security (R5 round 2): a dev login answer is never cached and its URL
/// (with the secret) never leaves in a `Referer`.
fn assert_private(response: &TestResponse, case: &str) {
    assert_eq!(
        header(response, "referrer-policy").as_deref(),
        Some("no-referrer"),
        "{case}"
    );
    assert_eq!(
        header(response, "cache-control").as_deref(),
        Some("no-store"),
        "{case}"
    );
}

/// Security (R5 round 2, N2): the request log records route templates, so
/// a login, right or wrong, never writes its secret segment to the log.
#[tokio::test]
async fn the_login_secret_never_reaches_the_log() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let writer = {
        let log = Arc::clone(&log);
        move || LogWriter(Arc::clone(&log))
    };
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(writer)
        .finish();
    // A current-thread test: the server's tasks run on this thread.
    let _default = tracing::subscriber::set_default(subscriber);
    let server = server().await;
    let wrong = "wrong-secret-0123456789abcdefghijk";
    for path in [login_path(ORIGIN), login_with(Some(wrong), ORIGIN)] {
        server.get(HOST, &path).await;
    }
    let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(
        text.contains(&format!(
            "/{{version}}/auth/login/{DEV_PROVIDER}/{{secret}}"
        )),
        "the route template is logged: {text}"
    );
    assert!(!text.contains(LOGIN_SECRET), "{text}");
    assert!(!text.contains(wrong), "{text}");
}

/// Appends log output to a shared buffer.
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Security (SEC-3): a login starts only with the per-start secret; a
/// missing or wrong one is the 404 of a disabled login, and never echoed.
#[tokio::test]
async fn dev_login_needs_the_secret() {
    let server = server().await;
    let right = server.get(HOST, &login_path(ORIGIN)).await;
    assert_eq!(right.status, StatusCode::FOUND);
    assert_private(&right, "the login");
    let wrong_same_length = "x".repeat(LOGIN_SECRET.len());
    let longer = format!("{LOGIN_SECRET}0");
    for secret in [
        None,
        Some(wrong_same_length.as_str()),
        Some(&LOGIN_SECRET[1..]),
        Some(longer.as_str()),
    ] {
        let response = server.get(HOST, &login_with(secret, ORIGIN)).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{secret:?}");
        assert_eq!(header(&response, "location"), None, "{secret:?}");
        assert_private(&response, &format!("{secret:?}"));
        let body = String::from_utf8_lossy(&response.body);
        assert!(!body.contains(LOGIN_SECRET), "{body}");
        if let Some(secret) = secret {
            assert!(!body.contains(secret), "{body}");
        }
    }
}

/// Security (SEC-3): what a proxy in front of a loopback server forwards
/// (`proxy_pass http://localhost:…` sends `Host: localhost:<port>`) gets no
/// sid without the secret, whatever project header it adds.
#[tokio::test]
async fn a_proxied_login_without_the_secret_is_404() {
    let server = server().await;
    for path in [login_with(None, ORIGIN), login_with(Some("guess"), ORIGIN)] {
        let response = server
            .request(
                "GET",
                "localhost:7350",
                &path,
                &[
                    ("x-sanity-project-id", "p1"),
                    ("x-forwarded-for", "203.0.113.9"),
                ],
            )
            .await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(header(&response, "location"), None, "{path}");
    }
}

#[tokio::test]
async fn dev_login_is_404_when_disabled() {
    let server = spawn_server(session::offline_builder().dev_login(None).build().unwrap()).await;
    let login = server.get(HOST, &login_path(ORIGIN)).await;
    assert_eq!(login.status, StatusCode::NOT_FOUND);
    let fetch = server.get(HOST, "/v2026-11-24/auth/fetch?sid=x").await;
    assert_eq!(fetch.status, StatusCode::NOT_FOUND);
}
