//! Single-use sid fetch, anti-enumeration, and per-account/per-address login
//! throttling.

use http::StatusCode;
use liberty_auth::{Password, PasswordHash, Verified, verify_password};
use liberty_core::{AuthLimits, UserId};
use liberty_store::NewUser;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::auth::header;
use super::super::session::{HOST, OTHER_HOST, STUDIO};
use super::harness::{
    ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, BOB_EMAIL, BOB_ID, BOB_PASSWORD, LoginFixture, form_body,
};
use super::password::LOGIN_PATH;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn fetch_sid_once_returns_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", STUDIO),
        ("type", "dual"),
    ]);
    let login = fx
        .server
        .send(
            "POST",
            HOST,
            LOGIN_PATH,
            &[("content-type", "application/x-www-form-urlencoded")],
            &body,
        )
        .await;
    assert_eq!(login.status, StatusCode::SEE_OTHER);
    let location = header(&login, "location").unwrap();
    let sid = location.strip_prefix(&format!("{STUDIO}#sid=")).unwrap();
    let fetch_path = format!("/v2026-11-24/auth/fetch?sid={sid}");

    let first = fx.server.get(HOST, &fetch_path).await;
    assert_eq!(first.status, StatusCode::OK);
    assert!(
        first.json()["token"]
            .as_str()
            .is_some_and(|t| t.len() == 64)
    );

    let second = fx.server.get(HOST, &fetch_path).await;
    assert_eq!(second.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_unknown_email_and_wrong_password_are_indistinguishable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;

    // Disabled user (even with correct password) and passwordless user must
    // produce the exact same 401 status and body.
    fx.create_user(
        "u-disabled",
        "disabled@example.test",
        "Disabled",
        ALICE_PASSWORD,
    )
    .await;
    fx.add_member("p1", "u-disabled", "editor").await;
    let disabled_id: UserId = "u-disabled".parse().unwrap();
    fx.store
        .access()
        .users()
        .disable(&disabled_id)
        .await
        .unwrap();

    let nopw_id: UserId = "u-nopw".parse().unwrap();
    fx.store
        .access()
        .users()
        .create(NewUser {
            id: &nopw_id,
            email: "nopw@example.test",
            name: "No Password",
            password_hash: None,
        })
        .await
        .unwrap();
    fx.add_member("p1", "u-nopw", "editor").await;

    let wrong_pw = post_login(&fx, ALICE_EMAIL, "wrong-password", None).await;
    let empty_pw = post_login(&fx, ALICE_EMAIL, "", None).await;
    let unknown_email = post_login(&fx, "nobody@example.test", "wrong-password", None).await;
    let invalid_email = post_login(&fx, "", "wrong-password", None).await;
    let disabled_user = post_login(&fx, "disabled@example.test", ALICE_PASSWORD, None).await;
    let passwordless = post_login(&fx, "nopw@example.test", ALICE_PASSWORD, None).await;

    for res in [
        &wrong_pw,
        &empty_pw,
        &unknown_email,
        &invalid_email,
        &disabled_user,
        &passwordless,
    ] {
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert_eq!(res.body, wrong_pw.body);
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cross_project_login_without_membership_signs_in_with_the_right_password(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;

    let callback = "http://localhost:4321/callback";
    let wrong_pw_body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", "wrong-password"),
        ("origin", callback),
        ("type", "token"),
    ]);
    let right_pw_body = form_body(&[
        ("email", ALICE_EMAIL),
        ("password", ALICE_PASSWORD),
        ("origin", callback),
        ("type", "token"),
    ]);
    let ct = [("content-type", "application/x-www-form-urlencoded")];

    // On p2.localhost, Alice is not a member: a wrong password is refused,
    // the right one signs her in with no role there (owner decisions F6:
    // Studio's request-access screen needs a signed-in non-member).
    let wrong_on_p2 = fx
        .server
        .send("POST", OTHER_HOST, LOGIN_PATH, &ct, &wrong_pw_body)
        .await;
    let non_member_on_p2 = fx
        .server
        .send("POST", OTHER_HOST, LOGIN_PATH, &ct, &right_pw_body)
        .await;
    assert_eq!(wrong_on_p2.status, StatusCode::UNAUTHORIZED);
    assert_eq!(non_member_on_p2.status, StatusCode::SEE_OTHER);

    // On p1.localhost (where Alice is a member) and on the global host, login succeeds.
    let ok_p1 = fx
        .server
        .send("POST", HOST, LOGIN_PATH, &ct, &right_pw_body)
        .await;
    assert_eq!(ok_p1.status, StatusCode::SEE_OTHER);

    let ok_global = fx
        .server
        .send("POST", "localhost", LOGIN_PATH, &ct, &right_pw_body)
        .await;
    assert_eq!(ok_global.status, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_transparently_rehashes_outdated_password_hash(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    // Hash with higher m_cost so verify_password returns `Verified::MatchNeedsRehash`
    // under `AuthLimits::DEFAULT` (19_456 KiB).
    let legacy_limits = AuthLimits {
        argon2_m_kib: 20_480,
        ..AuthLimits::DEFAULT
    };
    let pw = Password::new(ALICE_PASSWORD).unwrap();
    let legacy_hash = liberty_auth::hash_password(&pw, &legacy_limits).unwrap();
    let alice_id: UserId = ALICE_ID.parse().unwrap();
    fx.store
        .access()
        .users()
        .create(NewUser {
            id: &alice_id,
            email: ALICE_EMAIL,
            name: "Alice",
            password_hash: Some(legacy_hash.as_str()),
        })
        .await
        .unwrap();
    fx.add_member("p1", ALICE_ID, "editor").await;

    let res = post_login(&fx, ALICE_EMAIL, ALICE_PASSWORD, None).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);

    let updated = fx
        .store
        .access()
        .users()
        .find_by_email(ALICE_EMAIL)
        .await
        .unwrap()
        .expect("alice exists");
    let stored_hash = updated.password_hash.expect("password_hash stored");
    assert_ne!(stored_hash, legacy_hash.as_str());
    let phc = PasswordHash::new(stored_hash).unwrap();
    assert_eq!(
        verify_password(&pw, &phc, &AuthLimits::DEFAULT).unwrap(),
        Verified::Match
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn login_is_throttled_per_account_and_address(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = AuthLimits {
        failed_auth_per_minute_per_address: 3,
        failed_login_per_hour_per_account: 2,
        ..AuthLimits::DEFAULT
    };
    let fx = LoginFixture::start(pool, connect, limits).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    fx.add_member("p1", BOB_ID, "editor").await;

    // Per-account throttle: 2 failures across distinct IPs -> 3rd attempt
    // (even from a fresh IP with the right password and mixed case) is 429.
    for ip in ["203.0.113.1", "203.0.113.2"] {
        let res = post_login(&fx, ALICE_EMAIL, "bad-pw", Some(ip)).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
    let acct = post_login(
        &fx,
        "ALICE@Example.test",
        ALICE_PASSWORD,
        Some("203.0.113.3"),
    )
    .await;
    assert_throttled(&acct);

    // Per-address throttle: 3 failures from one IP across distinct accounts ->
    // 4th attempt from that IP is 429, while a fresh IP still succeeds.
    for email in ["u1@example.test", "u2@example.test", "u3@example.test"] {
        let res = post_login(&fx, email, "bad-pw", Some("198.51.100.9")).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
    let by_ip = post_login(&fx, BOB_EMAIL, BOB_PASSWORD, Some("198.51.100.9")).await;
    assert_throttled(&by_ip);

    let ok = post_login(&fx, BOB_EMAIL, BOB_PASSWORD, Some("198.51.100.10")).await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
}

async fn post_login(
    fx: &LoginFixture,
    email: &str,
    password: &str,
    forwarded_for: Option<&str>,
) -> liberty_testkit::TestResponse {
    let body = form_body(&[
        ("email", email),
        ("password", password),
        ("origin", STUDIO),
        ("type", "dual"),
    ]);
    let mut headers = vec![("content-type", "application/x-www-form-urlencoded")];
    if let Some(ip) = forwarded_for {
        headers.push(("x-forwarded-for", ip));
    }
    fx.server
        .send("POST", HOST, LOGIN_PATH, &headers, &body)
        .await
}

fn assert_throttled(response: &liberty_testkit::TestResponse) {
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = header(response, "retry-after")
        .expect("Retry-After header")
        .parse()
        .expect("integer Retry-After");
    assert!(retry >= 1, "{retry}");
}
