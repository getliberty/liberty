//! A direct Developer's deploy grant must agree with the CLI manifest API.

use std::time::Duration;

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture, PATH};
use crate::control::projects::schemas::{PATH as SCHEMAS, deployment};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn developer_deploy_grant_tracks_the_workspace_api(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = AuthLimits::DEFAULT;
    let fx = LoginFixture::start(pool, connect, limits).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "developer").await;
    fx.add_member("p2", ALICE_ID, "editor").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let body = deployment("default").to_string();
    let check = format!("{PATH}?permissions=sanity.project.deployStudio");
    let item = format!("{SCHEMAS}/_.schemas.default");
    let request =
        async |method: &str, path: &str| fx.server.request(method, "localhost", path, auth).await;
    let deploy = async || {
        fx.server
            .send("PUT", "localhost", SCHEMAS, auth, &body)
            .await
    };

    assert_eq!(
        request("GET", &check).await.json(),
        json!({"data":{"sanity.project.deployStudio":true}})
    );
    assert_eq!(deploy().await.status, StatusCode::NO_CONTENT);
    let list = request("GET", SCHEMAS).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.json()[0]["_id"], "_.schemas.default");
    assert_eq!(request("GET", &item).await.json(), list.json());
    assert_eq!(
        request("DELETE", &item).await.json(),
        json!({"deleted":true})
    );
    assert_eq!(request("GET", SCHEMAS).await.json(), json!([]));
    assert_eq!(deploy().await.status, StatusCode::NO_CONTENT);

    assert_eq!(
        request("GET", &SCHEMAS.replace("/p1/", "/p2/"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    fx.add_member("p1", ALICE_ID, "editor").await;
    *fx.clock.lock().unwrap() += limits.token_cache_ttl + Duration::from_millis(1);
    assert_eq!(
        request("GET", &check).await.json(),
        json!({"data":{"sanity.project.deployStudio":false}})
    );
    assert_eq!(request("GET", SCHEMAS).await.status, StatusCode::FORBIDDEN);
    assert_eq!(request("GET", &item).await.status, StatusCode::FORBIDDEN);
    assert_eq!(deploy().await.status, StatusCode::FORBIDDEN);
    assert_eq!(request("DELETE", &item).await.status, StatusCode::FORBIDDEN);
}
