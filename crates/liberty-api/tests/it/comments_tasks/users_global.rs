//! Global-host `/users/{ids}` tenant isolation, multi-project dedup,
//! synthetic/token callers, and `max_doc_ids` request bound (M5-C2 audit).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_api::DEV_PROVIDER;
use liberty_auth::{
    AnyOf, DevToken, DevTokenAuthenticator, SessionAuthenticator, SessionToken, TOKEN_USER_PREFIX,
    TokenAuthenticator, User,
};
use liberty_core::{AuthLimits, Limits, ProjectId, Timestamp, UserId};
use liberty_store::{NewProject, NewSession, NewUser, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::mentions::P1_HOST;
use crate::data::lake;

const GLOBAL_HOST: &str = "localhost";

fn future_timestamp(offset: Duration) -> Timestamp {
    let future = SystemTime::now()
        .checked_add(offset)
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap()
}

pub(super) async fn create_user(store: &Store, id: &str, name: &str, email: &str) -> UserId {
    let uid: UserId = id.parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &uid,
            email,
            name,
            password_hash: None,
        })
        .await
        .unwrap();
    uid
}

pub(super) async fn issue_session(store: &Store, uid: &UserId) -> String {
    let issued = SessionToken::generate();
    let digest = issued.sha256();
    store
        .access()
        .sessions()
        .create(NewSession {
            user: uid,
            token_sha256: &digest,
            expires_at: future_timestamp(Duration::from_secs(3600)),
        })
        .await
        .unwrap();
    issued.expose().to_owned()
}

pub(super) async fn get_json(
    server: &TestServer,
    host: &str,
    path: &str,
    token: &str,
) -> (StatusCode, Value) {
    let auth = format!("Bearer {token}");
    let res = server
        .request("GET", host, path, &[("authorization", auth.as_str())])
        .await;
    (res.status, res.json())
}

async fn server_with_dev_user(store: Store, raw_token: &str, user_id: &str) -> TestServer {
    let p1: ProjectId = "p1".parse().unwrap();
    let dev_token = DevToken::new(raw_token.to_owned()).unwrap();
    let dev_auth = DevTokenAuthenticator::new(
        &dev_token,
        User::dev(
            user_id,
            "Synthetic User",
            "synthetic@example.test",
            DEV_PROVIDER,
        ),
        BTreeSet::from([p1]),
    );
    let state = builder_with_store(store)
        .auth(Arc::new(dev_auth))
        .build()
        .unwrap();
    spawn_server(state).await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn users_by_ids_global_host_isolation_dedup_and_synthetic_callers(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let p1: ProjectId = "p1".parse().unwrap();
    let p2: ProjectId = "p2".parse().unwrap();
    let p3: ProjectId = "p3".parse().unwrap();
    for (id, name) in [(&p2, "Project Two"), (&p3, "Project Three")] {
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                id.clone(),
                name.to_owned(),
            ))
            .await
            .unwrap();
    }

    let alice = create_user(&store, "u-alice", "Alice", "alice@example.test").await;
    let bob = create_user(&store, "u-bob", "Bob", "bob@example.test").await;
    let charlie = create_user(&store, "u-charlie", "Charlie", "charlie@example.test").await;
    // Alice and Bob share TWO projects (p1 and p3); Charlie is isolated in p2.
    for project in [&p1, &p3] {
        store
            .access()
            .memberships()
            .upsert(project, &alice, "administrator")
            .await
            .unwrap();
        store
            .access()
            .memberships()
            .upsert(project, &bob, "editor")
            .await
            .unwrap();
    }
    store
        .access()
        .memberships()
        .upsert(&p2, &charlie, "administrator")
        .await
        .unwrap();
    let alice_token = issue_session(&store, &alice).await;

    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let srv = spawn_server(
        builder_with_store(store.clone())
            .auth(Arc::new(AnyOf::new(sessions, tokens)))
            .build()
            .unwrap(),
    )
    .await;

    // Global host returns Bob once (deduplicated across p1 & p3) and hides Charlie (p2 only).
    let (status, batch) = get_json(
        &srv,
        GLOBAL_HOST,
        "/v2021-06-07/users/u-bob,u-charlie,u-alice",
        &alice_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{batch}");
    assert_eq!(
        batch,
        json!([
            {"id": "u-bob", "sanityUserId": "u-bob", "displayName": "Bob", "email": "bob@example.test"},
            {"id": "u-alice", "sanityUserId": "u-alice", "displayName": "Alice", "email": "alice@example.test"}
        ])
    );

    let (status, isolated) = get_json(
        &srv,
        GLOBAL_HOST,
        "/v2021-06-07/users/u-charlie",
        &alice_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{isolated}");
    assert_eq!(isolated, json!([]));

    // Synthetic non-UserId dev user (`dev.user`) on global host returns 200 [] (never 500) for others.
    let dev_tok = "synthetic-dev-token-0123456789abcdef";
    let dev_srv = server_with_dev_user(store.clone(), dev_tok, "dev.user").await;
    let (status, other) =
        get_json(&dev_srv, GLOBAL_HOST, "/v2021-06-07/users/u-alice", dev_tok).await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(other, json!([]));
    let (status, own) = get_json(
        &dev_srv,
        GLOBAL_HOST,
        "/v2021-06-07/users/dev.user",
        dev_tok,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["id"], json!("dev.user"));

    // TOKEN_USER_PREFIX caller on global host returns 200 [] for other ids.
    let robot_tok = "robot-prefix-token-0123456789abcdef";
    let robot_id = format!("{TOKEN_USER_PREFIX}robot-1");
    let robot_srv = server_with_dev_user(store, robot_tok, &robot_id).await;
    let (status, robot_other) = get_json(
        &robot_srv,
        GLOBAL_HOST,
        "/v2021-06-07/users/u-alice",
        robot_tok,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{robot_other}");
    assert_eq!(robot_other, json!([]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn users_by_ids_enforces_max_doc_ids_bound(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let srv = lake::server(store).await;
    let too_many = (0..=Limits::DEFAULT.request.max_doc_ids)
        .map(|i| format!("u-{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let path = format!("/v2021-06-07/users/{too_many}");
    let res = srv.request("GET", P1_HOST, &path, &[lake::ADMIN]).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{:?}", res.body);
    assert_eq!(res.json()["error"]["type"], json!("validationError"));
}
