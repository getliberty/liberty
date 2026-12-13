//! Dev-token user with a seeded `public.users` + `public.memberships` row
//! (the exact setup `xtask/src/harness/seed.rs` runs for Studio e2e).

use std::collections::BTreeSet;
use std::sync::Arc;

use http::StatusCode;
use liberty_api::DEV_PROVIDER;
use liberty_auth::{DevToken, DevTokenAuthenticator, Role, User};
use liberty_core::{ProjectId, UserId};
use liberty_store::NewUser;
use liberty_testkit::{builder_with_store, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::mentions::{P1_HOST, SYSTEM_GROUPS_QUERY};
use crate::data::lake;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn dev_token_user_with_membership_appears_in_mentions_and_system_groups(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let project: ProjectId = "p1".parse().unwrap();
    let dev_uid: UserId = "u-dev-seeded".parse().unwrap();

    // Mirrors what `xtask/src/harness/seed.rs` persists for the dev identity.
    store
        .access()
        .users()
        .create(NewUser {
            id: &dev_uid,
            email: "dev-seeded@example.test",
            name: "Seeded Dev",
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&project, &dev_uid, Role::Administrator.name())
        .await
        .unwrap();

    let raw_token = "dev-token-for-mentions-test-0123456789";
    let dev_token = DevToken::new(raw_token.to_owned()).unwrap();
    let dev_auth = DevTokenAuthenticator::new(
        &dev_token,
        User::dev(
            dev_uid.as_str(),
            "Seeded Dev",
            "dev-seeded@example.test",
            DEV_PROVIDER,
        ),
        BTreeSet::from([project]),
    );
    let state = builder_with_store(store)
        .auth(Arc::new(dev_auth))
        .build()
        .unwrap();
    let srv = spawn_server(state).await;
    let auth_header = format!("Bearer {raw_token}");
    let bearer = ("authorization", auth_header.as_str());

    let proj = srv
        .request("GET", P1_HOST, "/v2025-02-19/projects/p1", &[bearer])
        .await;
    assert_eq!(proj.status, StatusCode::OK, "{:?}", proj.body);
    let members = proj.json()["members"].clone();
    assert_eq!(members.as_array().map(Vec::len), Some(1), "{members}");
    assert_eq!(members[0]["id"], json!("u-dev-seeded"));
    assert_eq!(members[0]["isCurrentUser"], json!(true));
    assert_eq!(members[0]["isRobot"], json!(false));

    let groups = srv
        .request("GET", P1_HOST, SYSTEM_GROUPS_QUERY, &[bearer])
        .await;
    assert_eq!(groups.status, StatusCode::OK, "{:?}", groups.body);
    let admin_group = groups.json()["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["_id"] == json!("_.groups.administrator"))
        .cloned()
        .expect("administrator group");
    assert_eq!(admin_group["members"], json!(["u-dev-seeded"]));
}
