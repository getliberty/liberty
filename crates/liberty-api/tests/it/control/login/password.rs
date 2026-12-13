//! Password login endpoints, HTML form CSP, and redirects (`#sid=` and CLI
//! `?url=`).

use http::StatusCode;
use liberty_api::PASSWORD_PROVIDER;
use liberty_core::AuthLimits;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::auth::header;
use super::super::session::HOST;
use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture, form_body};

pub(super) const LOGIN_PATH: &str = "/v2026-11-24/auth/login/password";

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn providers_list_password_provider(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let response = fx.server.get(HOST, "/v2026-11-24/auth/providers").await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    let providers = body["providers"].as_array().unwrap();
    let pw = providers
        .iter()
        .find(|p| p["name"] == PASSWORD_PROVIDER)
        .expect("password provider listed");
    assert_eq!(pw["url"], format!("http://{HOST}{LOGIN_PATH}"));
    assert!(pw["title"].as_str().is_some_and(|t| !t.is_empty()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_page_get_renders_form_for_allowed_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let url = format!(
        "{LOGIN_PATH}?origin=http%3A%2F%2Flocalhost%3A3333%2Fstudio&projectId=p1&type=dual"
    );
    let response = fx.server.get(HOST, &url).await;
    assert_eq!(response.status, StatusCode::OK);
    let html = String::from_utf8(response.body.to_vec()).unwrap();
    assert!(html.contains("<form method=\"post\""));
    assert!(html.contains(&format!("action=\"{LOGIN_PATH}\"")));
    assert!(html.contains("name=\"email\""));
    assert!(html.contains("name=\"password\""));
    assert!(html.contains("http://localhost:3333/studio"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_form_has_no_third_party_assets_and_strict_csp(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let url = format!("{LOGIN_PATH}?origin=http%3A%2F%2Flocalhost%3A3333%2Fdesk&type=dual");
    let response = fx.server.get(HOST, &url).await;
    assert_eq!(response.status, StatusCode::OK);
    let csp = header(&response, "content-security-policy").expect("CSP header");
    assert_eq!(
        csp,
        "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' http://localhost:3333; frame-ancestors 'none'; base-uri 'none'"
    );
    assert_eq!(
        header(&response, "x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        header(&response, "x-frame-options").as_deref(),
        Some("DENY")
    );
    assert_eq!(
        header(&response, "referrer-policy").as_deref(),
        Some("no-referrer")
    );
    assert_eq!(
        header(&response, "cache-control").as_deref(),
        Some("no-store")
    );
    let html = String::from_utf8(response.body.to_vec()).unwrap();
    assert!(
        html.contains("<code>http://localhost:3333</code>"),
        "{html}"
    );
    assert!(html.contains("<code>p1</code>"), "{html}");
    let lower = html.to_ascii_lowercase();
    assert!(!lower.contains("<script"), "{html}");
    assert!(!lower.contains("<link"), "{html}");
    assert!(!lower.contains("<img"), "{html}");
    assert!(!lower.contains("src="), "{html}");
    assert!(!lower.contains("@import"), "{html}");

    // CLI `type=token` redirects allow the exact validated loopback origin in `form-action`.
    for (callback, expected_origin) in [
        ("http://127.0.0.1:4321/callback", "http://127.0.0.1:4321"),
        ("http://[::1]:4321/callback", "http://[::1]:4321"),
    ] {
        let query = form_body(&[("origin", callback), ("type", "token")]);
        let cli_get = fx
            .server
            .get("localhost", &format!("{LOGIN_PATH}?{query}"))
            .await;
        assert_eq!(cli_get.status, StatusCode::OK, "GET {callback}");
        let cli_csp = header(&cli_get, "content-security-policy").expect("CLI CSP header");
        assert_eq!(
            cli_csp,
            format!(
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' {expected_origin}; frame-ancestors 'none'; base-uri 'none'"
            )
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_origin_not_allowed_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    for bad_origin in [
        "http://evil.test/studio",
        "http://localhost:3333@evil.test/",
        "javascript:alert(1)",
        "http://localhost:3333/#frag",
        // Not an exact browser origin (`liberty_core::Origin`): refused
        // before the allowlist, with the same status.
        "http://LOCALHOST:3333/studio",
        "http://localhost:80/studio",
        "http://*.localhost:3333/",
    ] {
        let query = form_body(&[("origin", bad_origin), ("type", "dual")]);
        let get = fx.server.get(HOST, &format!("{LOGIN_PATH}?{query}")).await;
        assert_eq!(get.status, StatusCode::BAD_REQUEST, "GET {bad_origin}");

        let body = form_body(&[
            ("email", ALICE_EMAIL),
            ("password", ALICE_PASSWORD),
            ("origin", bad_origin),
            ("type", "dual"),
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
        assert_eq!(post.status, StatusCode::BAD_REQUEST, "POST {bad_origin}");
        assert_eq!(header(&post, "location"), None, "POST {bad_origin}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_post_redirects_to_origin_with_sid(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", "http://localhost:3333/desk"),
        ("type", "dual"),
    ]);
    let response = fx
        .server
        .send(
            "POST",
            HOST,
            LOGIN_PATH,
            &[("content-type", "application/x-www-form-urlencoded")],
            &body,
        )
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = header(&response, "location").expect("Location");
    let sid = location
        .strip_prefix("http://localhost:3333/desk#sid=")
        .unwrap_or_else(|| panic!("unexpected Location: {location}"));
    assert_eq!(sid.len(), 64);
    assert_eq!(
        header(&response, "referrer-policy").as_deref(),
        Some("no-referrer")
    );
    assert_eq!(
        header(&response, "cache-control").as_deref(),
        Some("no-store")
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_post_rejects_cross_site_sec_fetch_site_and_allows_same_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", "http://localhost:3333/desk"),
        ("type", "dual"),
    ]);

    for blocked in ["cross-site", "same-site", "unexpected"] {
        let res = fx
            .server
            .send(
                "POST",
                HOST,
                LOGIN_PATH,
                &[
                    ("content-type", "application/x-www-form-urlencoded"),
                    ("sec-fetch-site", blocked),
                ],
                &body,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{blocked}");
        assert_eq!(header(&res, "location"), None, "{blocked}");
    }

    for allowed in ["same-origin", "none"] {
        let res = fx
            .server
            .send(
                "POST",
                HOST,
                LOGIN_PATH,
                &[
                    ("content-type", "application/x-www-form-urlencoded"),
                    ("sec-fetch-site", allowed),
                ],
                &body,
            )
            .await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{allowed}");
    }
}
