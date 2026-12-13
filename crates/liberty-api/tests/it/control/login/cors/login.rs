//! A project's stored origins and the Studio login redirect (owner
//! decisions `2026-12-18-owner-decisions-resolved` F5; human review: auth):
//! an origin stored with credentials admits the redirect on its own
//! project's host, as on the hosted service; one stored without
//! credentials, another project's, and any on the global host do not. A
//! session handed to a stored origin is bound to its project; the dev
//! login, whose token no project can bind, never redirects to one.

use std::time::Duration;

use http::StatusCode;
use liberty_api::dev_login_path;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{add, caller, created_id};
use crate::control::auth::header;
use crate::control::login::harness::{
    ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture, form_body,
};
use crate::control::session::{HOST, OTHER_HOST, STUDIO, login_secret};

/// Stored with credentials.
const APP: &str = "https://app.example";
/// Stored without credentials.
const SITE: &str = "https://site.example";

const LOGIN: &str = "/v2026-11-24/auth/login/password";

/// The status of the login form on `host` for a Studio at `origin`.
async fn form(fx: &LoginFixture, host: &str, origin: &str) -> StatusCode {
    let query = form_body(&[("origin", origin), ("type", "dual")]);
    fx.server
        .get(host, &format!("{LOGIN}?{query}"))
        .await
        .status
}

/// Waits until `origin` admits the login form on `host`: the stored
/// origins are cached per node and revalidated every second, so three
/// seconds is a generous bound.
async fn admitted(fx: &LoginFixture, host: &str, origin: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let query = form_body(&[("origin", origin), ("type", "dual")]);
    loop {
        let answer = fx.server.get(host, &format!("{LOGIN}?{query}")).await;
        if answer.status == StatusCode::OK {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{origin} on {host}: still {} {:?}",
            answer.status,
            answer.body
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_stored_credentialed_origin_admits_the_login_on_its_project_host_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let bearer = caller(&fx, "administrator").await;
    created_id(&add(&fx, &bearer, SITE, false).await);
    created_id(&add(&fx, &bearer, APP, true).await);

    // Once the later origin shows, the earlier one is loaded too.
    admitted(&fx, HOST, APP).await;
    assert_eq!(
        form(&fx, HOST, STUDIO).await,
        StatusCode::OK,
        "the operator's list"
    );
    for (host, origin, why) in [
        (HOST, SITE, "stored without credentials"),
        (HOST, "https://evil.example", "not stored"),
        (OTHER_HOST, APP, "another project's origin"),
        ("localhost", APP, "the global host"),
    ] {
        assert_eq!(
            form(&fx, host, origin).await,
            StatusCode::BAD_REQUEST,
            "{why}"
        );
    }

    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", APP),
        ("type", "dual"),
    ]);
    let content = [("content-type", "application/x-www-form-urlencoded")];
    let signed_in = fx.server.send("POST", HOST, LOGIN, &content, &body).await;
    assert_eq!(
        signed_in.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        signed_in.body
    );
    let location = header(&signed_in, "location").unwrap();
    assert!(location.starts_with(&format!("{APP}#sid=")), "{location}");
    let global = fx
        .server
        .send("POST", "localhost", LOGIN, &content, &body)
        .await;
    assert_eq!(
        global.status,
        StatusCode::BAD_REQUEST,
        "never on the global host"
    );
}

/// A Studio's session token, signed in as Alice on `host` through `origin`.
async fn studio_token(fx: &LoginFixture, host: &str, origin: &str) -> String {
    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", origin),
        ("type", "dual"),
    ]);
    let content = [("content-type", "application/x-www-form-urlencoded")];
    let signed_in = fx.server.send("POST", host, LOGIN, &content, &body).await;
    let location = header(&signed_in, "location").expect("a redirect");
    let (_, sid) = location.split_once("#sid=").expect("a sid");
    let fetched = fx
        .server
        .get(host, &format!("/v2026-11-24/auth/fetch?sid={sid}"))
        .await;
    assert_eq!(fetched.status, StatusCode::OK, "{:?}", fetched.body);
    format!("Bearer {}", fetched.json()["token"].as_str().unwrap())
}

/// A session handed to an origin the project stores (not one the operator
/// lists) authenticates on that project only (decision
/// `2026-12-18-session-admission-fix`): another project, and the global
/// host without one, refuse it as unknown credentials (401), on the data
/// plane and for management alike. The operator's origins keep user-wide
/// sessions.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_session_through_a_stored_origin_is_bound_to_its_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let admin = caller(&fx, "administrator").await;
    fx.add_member("p2", ALICE_ID, "administrator").await;
    created_id(&add(&fx, &admin, APP, true).await);
    admitted(&fx, HOST, APP).await;
    let bound = studio_token(&fx, HOST, APP).await;
    let wide = studio_token(&fx, HOST, STUDIO).await;
    let status = async |method: &str, host: &str, path: &str, bearer: &str| {
        let headers = [
            ("authorization", bearer),
            ("content-type", "application/json"),
        ];
        let body = json!({"allowCredentials": false, "origin": SITE}).to_string();
        fx.server
            .send(method, host, path, &headers, &body)
            .await
            .status
    };
    let me = "/v2025-02-19/users/me";
    let query = "/v2025-02-19/data/query/d1?query=*";
    for (host, path) in [
        (HOST, me),
        (HOST, query),
        ("localhost", "/v2025-02-19/projects/p1"),
    ] {
        assert_eq!(
            status("GET", host, path, &bound).await,
            StatusCode::OK,
            "{host}{path}"
        );
    }
    for (host, path) in [(OTHER_HOST, me), (OTHER_HOST, query), ("localhost", me)] {
        let refused = status("GET", host, path, &bound).await;
        assert_eq!(refused, StatusCode::UNAUTHORIZED, "{host}{path}");
        assert_eq!(
            status("GET", host, path, &wide).await,
            StatusCode::OK,
            "{host}{path}"
        );
    }
    let other = "/v2025-08-14/projects/p2/cors";
    assert_eq!(
        status("POST", "localhost", other, &bound).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status("POST", "localhost", other, &wide).await,
        StatusCode::CREATED
    );
    let own = "/v2025-08-14/projects/p1/cors";
    assert_eq!(
        status("POST", "localhost", own, &bound).await,
        StatusCode::CREATED
    );
}

/// The dev login hands out the operator's dev token, which no project can
/// bind, so an origin only the project stores never receives it (decision
/// `2026-12-18-session-admission-fix`); the operator's list still does.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn the_dev_login_never_redirects_to_a_stored_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let admin = caller(&fx, "administrator").await;
    created_id(&add(&fx, &admin, APP, true).await);
    admitted(&fx, HOST, APP).await;
    let dev_login = |origin: &str| {
        let query = form_body(&[("origin", origin), ("type", "dual")]);
        format!("{}?{query}", dev_login_path(&login_secret()))
    };
    let stored = fx.server.get(HOST, &dev_login(APP)).await;
    assert_eq!(stored.status, StatusCode::BAD_REQUEST, "{:?}", stored.body);
    assert_eq!(header(&stored, "location"), None);
    let listed = fx.server.get(HOST, &dev_login(STUDIO)).await;
    assert_eq!(listed.status, StatusCode::FOUND, "{:?}", listed.body);
}
