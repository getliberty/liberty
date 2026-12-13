//! Shared HTTP test harness for M5-G2b write-grant tests over real
//! `public.users`, `public.roles`, `public.memberships`, `public.sessions`,
//! and `AnyOf<SessionAuthenticator, TokenAuthenticator>`.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_auth::{AnyOf, SessionAuthenticator, SessionToken, TokenAuthenticator};
use liberty_core::{AuthLimits, ProjectId, Timestamp, UserId};
use liberty_store::{NewRole, NewSession, NewUser, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake;

pub(super) const HOST: &str = lake::HOST;
pub(super) const MUTATE_D1: &str = "/v2025-02-19/data/mutate/d1?returnIds=true";
pub(super) const ACTIONS_D1: &str = "/v2025-02-19/data/actions/d1";

pub(super) struct WriteGrantEnv {
    pub(super) store: Store,
    pub(super) server: TestServer,
    pub(super) admin_token: String,
}

impl WriteGrantEnv {
    pub(super) async fn new(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        docs: &[&str],
    ) -> Self {
        let store = lake::store(pool, connect, docs).await;
        let admin_token = lake::issue(&store, "p1", "administrator").await;
        let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
        let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
        let auth = Arc::new(AnyOf::new(sessions, tokens));
        let state = builder_with_store(store.clone())
            .auth(auth)
            .management(&liberty_core::Limits::DEFAULT)
            .unwrap()
            .build()
            .unwrap();
        let server = spawn_server(state).await;
        Self {
            store,
            server,
            admin_token,
        }
    }

    pub(super) async fn create_role(&self, name: &str, title: &str, grants_json: &str) {
        create_role(&self.store, name, title, grants_json).await;
    }

    pub(super) async fn session_for(&self, user_id: &str, role_name: &str) -> String {
        session_for(&self.store, user_id, role_name).await
    }

    pub(super) async fn send_json(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: &Value,
    ) -> (StatusCode, Value) {
        let header = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = header
            .iter()
            .map(|h| ("authorization", h.as_str()))
            .collect();
        let res = self
            .server
            .send(method, HOST, path, &headers, &body.to_string())
            .await;
        let parsed = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        (res.status, parsed)
    }

    pub(super) async fn post(
        &self,
        path: &str,
        token: Option<&str>,
        body: &Value,
    ) -> (StatusCode, Value) {
        self.send_json("POST", path, token, body).await
    }

    pub(super) async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let header = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = header
            .iter()
            .map(|h| ("authorization", h.as_str()))
            .collect();
        let res = self.server.request("GET", HOST, path, &headers).await;
        let parsed = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        (res.status, parsed)
    }

    /// Reads one document as administrator in raw perspective (`Value::Null` if absent).
    pub(super) async fn doc_raw(&self, dataset: &str, id: &str) -> Value {
        let path = format!("/v2025-02-19/data/doc/{dataset}/{id}");
        let (status, body) = self.get(&path, Some(&self.admin_token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["documents"]
            .as_array()
            .and_then(|docs| docs.first())
            .cloned()
            .unwrap_or(Value::Null)
    }
}

/// Creates the custom role `name` in `p1` with `grants_json`.
pub(crate) async fn create_role(store: &Store, name: &str, title: &str, grants_json: &str) {
    let project: ProjectId = "p1".parse().unwrap();
    store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &project,
            name,
            title,
            description: "",
            grants_json,
        })
        .await
        .unwrap();
}

/// A session token of a new user `user_id`, a member of `p1` with
/// `role_name` (custom roles included, which a project token cannot have).
pub(crate) async fn session_for(store: &Store, user_id: &str, role_name: &str) -> String {
    session_in(store, &"p1".parse().unwrap(), user_id, role_name).await
}

/// A session token of a new user `user_id`, a member of `project` (which
/// must exist) with `role_name`: a stranger to every other project.
pub(crate) async fn session_in(
    store: &Store,
    project: &ProjectId,
    user_id: &str,
    role_name: &str,
) -> String {
    let uid: UserId = user_id.parse().unwrap();
    let email = format!("{user_id}@example.test");
    store
        .access()
        .users()
        .create(NewUser {
            id: &uid,
            email: &email,
            name: user_id,
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(project, &uid, role_name)
        .await
        .unwrap();
    let issued = SessionToken::generate();
    let digest = issued.sha256();
    let expires = future_timestamp(Duration::from_secs(3600));
    store
        .access()
        .sessions()
        .create(NewSession {
            user: &uid,
            token_sha256: &digest,
            expires_at: expires,
        })
        .await
        .unwrap();
    issued.expose().to_owned()
}

/// Asserts exact WP §10.3 `403` `mutationError` with an
/// `insufficientPermissionsError` item.
pub(super) fn assert_insufficient_permissions(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["type"], json!("mutationError"), "{body}");
    assert_eq!(
        body["error"]["description"],
        json!("Mutation failed"),
        "{body}"
    );
    let items = body["error"]["items"].as_array().expect("items array");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(
        items[0]["error"]["type"],
        json!("insufficientPermissionsError"),
        "{body}"
    );
    assert!(
        items[0]["error"]["description"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "expected non-empty item description: {body}"
    );
}

fn future_timestamp(offset: Duration) -> Timestamp {
    let future = SystemTime::now()
        .checked_add(offset)
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap()
}
