//! The per-user, per-project preferences API (`@sanity/sdk`).

use http::StatusCode;
use liberty_testkit::{TestServer, spawn_server};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::session::{self, BEARER, HOST, OTHER_HOST};

const BASE: &str = "/v2025-02-19/projects/p1/users/me/preferences";

async fn server(pool: PgPoolOptions, connect: PgConnectOptions) -> TestServer {
    spawn_server(session::with_database(pool, connect).await).await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn preferences_default_set_and_reset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let read = format!("{BASE}?keys=studio.timeZone&keys=studio.paneLayout");

    let defaults = server.request("GET", HOST, &read, &[BEARER]).await;
    assert_eq!(defaults.status, StatusCode::OK);
    insta::assert_json_snapshot!("preferences_defaults", defaults.json());

    let set = server
        .send(
            "PUT",
            HOST,
            &format!("{BASE}/studio.timeZone"),
            &[BEARER],
            r#"{"value":{"tz":"Europe/Amsterdam"}}"#,
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    // The echo carries the stored `value` (the Studio e2e spec
    // `documentTypeListContextMenu.spec.ts` asserts `toMatchObject({key,
    // value})` on the PUT's response body) next to the read fields
    // `@sanity/sdk` caches (`activeValue`, `activeLevel`, `canEdit`).
    let set = set.json();
    assert_eq!(set["value"], set["activeValue"], "{set}");
    insta::assert_json_snapshot!("preferences_set", set);

    // A read answers the same preference, without the echo's `value`.
    let mut read_fields = set.clone();
    read_fields
        .as_object_mut()
        .expect("the echo is an object")
        .remove("value");
    let after = server.request("GET", HOST, &read, &[BEARER]).await.json();
    assert_eq!(after["data"][0], read_fields);

    let reset = server
        .request(
            "DELETE",
            HOST,
            &format!("{BASE}/studio.timeZone"),
            &[BEARER],
        )
        .await;
    assert_eq!(reset.status, StatusCode::OK);
    assert_eq!(
        server.request("GET", HOST, &read, &[BEARER]).await.json(),
        defaults.json()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn preferences_patch_changes_lists(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let body = r#"{"data":[
        {"key":"studio.recent","add":[{"ref":"a"},{"ref":"b","data":{"n":1}}],"at":"end"},
        {"key":"studio.recent","add":[{"ref":"c"}],"at":"start","remove":["a"]}
    ]}"#;
    let patched = server.send("PATCH", HOST, BASE, &[BEARER], body).await;
    assert_eq!(patched.status, StatusCode::OK, "{:?}", patched.body);
    insta::assert_json_snapshot!("preferences_patched", patched.json());

    let missing_at = server
        .send(
            "PATCH",
            HOST,
            BASE,
            &[BEARER],
            r#"{"data":[{"key":"k","add":[{"ref":"x"}]}]}"#,
        )
        .await;
    assert_eq!(missing_at.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn preferences_need_a_user_keys_and_a_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let anonymous = server.get(HOST, &format!("{BASE}?keys=a")).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let no_keys = server.request("GET", HOST, BASE, &[BEARER]).await;
    assert_eq!(no_keys.status, StatusCode::BAD_REQUEST);
    let nul = server
        .send(
            "PUT",
            HOST,
            &format!("{BASE}/a%00b"),
            &[BEARER],
            r#"{"value":1}"#,
        )
        .await;
    assert_eq!(nul.status, StatusCode::BAD_REQUEST);
    let too_big = format!(r#"{{"value":"{}"}}"#, "x".repeat(16 * 1024));
    let big = server
        .send("PUT", HOST, &format!("{BASE}/big"), &[BEARER], &too_big)
        .await;
    assert_eq!(big.status, StatusCode::BAD_REQUEST);
    // p2 does not exist; the token is not valid there either.
    let other = server
        .request(
            "GET",
            OTHER_HOST,
            "/v2025-02-19/projects/p2/users/me/preferences?keys=a",
            &[BEARER],
        )
        .await;
    assert_eq!(other.status, StatusCode::UNAUTHORIZED);
}
