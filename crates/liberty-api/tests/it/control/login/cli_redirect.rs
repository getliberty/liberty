//! Sanity CLI `type=token` loopback callback redirects for both password login
//! and dev login.

use http::StatusCode;
use liberty_api::DEV_PROVIDER;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::auth::header;
use super::super::session::{HOST, LOGIN_SECRET};
use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture, form_body};
use super::password::LOGIN_PATH;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cli_login_type_token_redirects_with_url_param(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let callback = "http://localhost:4321/callback";
    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", callback),
        ("type", "token"),
    ]);
    let form = ("content-type", "application/x-www-form-urlencoded");
    let client = ("x-forwarded-for", "203.0.113.8");
    for (headers, scheme) in [
        (vec![form], "http"),
        (vec![form, client, ("x-forwarded-proto", "https")], "https"),
    ] {
        let response = fx
            .server
            .send("POST", HOST, LOGIN_PATH, &headers, &body)
            .await;
        assert_cli_exchange(&fx, &response, scheme).await;
    }
}

async fn assert_cli_exchange(
    fx: &LoginFixture,
    response: &liberty_testkit::TestResponse,
    scheme: &str,
) {
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = header(response, "location").expect("Location");
    let encoded_url = location
        .strip_prefix("http://localhost:4321/callback?url=")
        .expect("redirect to the CLI loopback callback");
    let decoded = percent_encoding::percent_decode_str(encoded_url)
        .decode_utf8()
        .unwrap();
    let expected_prefix = format!("{scheme}://{HOST}/v2026-11-24/auth/fetch?sid=");
    let sid = decoded
        .strip_prefix(&expected_prefix)
        .expect("fetch URL uses the public scheme and API host");
    assert_eq!(sid.len(), 64);

    let fetch_path = format!("/v2026-11-24/auth/fetch?sid={sid}");
    let fetched = fx.server.get(HOST, &fetch_path).await;
    assert_eq!(fetched.status, StatusCode::OK);
    let token = fetched.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);

    let again = fx.server.get(HOST, &fetch_path).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cli_callback_origin_must_be_loopback(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    for bad in [
        "https://localhost:4321/callback",
        "https://127.0.0.1:4321/callback",
        "https://[::1]:4321/callback",
        "http://evil.test:4321/callback",
        "http://localhost.evil.test:4321/callback",
        "http://127.0.0.2:4321/callback",
        "http://[::2]:4321/callback",
        "http://localhost/callback",
        "http://[::1]/callback",
        "http://localhost:0/callback",
        "http://[::1]:0/callback",
        "http://localhost:4321@evil.test/callback",
        "http://[::1]:4321@evil.test/callback",
        "http://localhost:4321/callback?url=http://evil.test",
        "http://localhost:4321/callback#frag",
    ] {
        let query = form_body(&[("origin", bad), ("type", "token")]);
        let get = fx.server.get(HOST, &format!("{LOGIN_PATH}?{query}")).await;
        assert_eq!(get.status, StatusCode::BAD_REQUEST, "GET {bad}");

        let body = form_body(&[
            ("email", ALICE_EMAIL),
            ("password", ALICE_PASSWORD),
            ("origin", bad),
            ("type", "token"),
        ]);
        let post = fx
            .server
            .send(
                "POST",
                HOST,
                LOGIN_PATH,
                &[("content-type", "application/x-www-form-urlencoded")],
                &body,
            )
            .await;
        assert_eq!(post.status, StatusCode::BAD_REQUEST, "POST {bad}");
    }

    for good in [
        "http://localhost:4321/callback",
        "http://127.0.0.1:4321/callback",
        "http://[::1]:4321/callback",
    ] {
        let query = form_body(&[("origin", good), ("type", "token")]);
        let get = fx.server.get(HOST, &format!("{LOGIN_PATH}?{query}")).await;
        assert_eq!(get.status, StatusCode::OK, "GET {good}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn dev_login_serves_cli_redirect_too(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let query = form_body(&[
        ("origin", "http://127.0.0.1:4321/callback"),
        ("type", "token"),
    ]);
    let path = format!("/v2026-11-24/auth/login/{DEV_PROVIDER}/{LOGIN_SECRET}?{query}");
    let response = fx.server.get("localhost", &path).await;
    assert_eq!(response.status, StatusCode::FOUND);
    let location = header(&response, "location").expect("Location");
    let encoded_url = location
        .strip_prefix("http://127.0.0.1:4321/callback?url=")
        .unwrap_or_else(|| panic!("unexpected dev CLI Location: {location}"));
    let decoded = percent_encoding::percent_decode_str(encoded_url)
        .decode_utf8()
        .unwrap();
    let sid = decoded
        .strip_prefix("http://localhost/v2026-11-24/auth/fetch?sid=")
        .unwrap_or_else(|| panic!("unexpected dev fetch URL: {decoded}"));

    let fetched = fx
        .server
        .get("localhost", &format!("/v2026-11-24/auth/fetch?sid={sid}"))
        .await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(
        fetched.json(),
        json!({"token": super::super::session::TOKEN})
    );
}
