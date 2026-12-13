//! Shared fixture over real `public.users`, `public.roles`, `public.memberships`,
//! `public.sessions`, and `SessionAuthenticator` + `TokenAuthenticator` via `AnyOf`.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_auth::{AnyOf, SessionAuthenticator, SessionToken, TokenAuthenticator};
use liberty_core::{AuthLimits, ProjectId, Timestamp, UserId};
use liberty_store::{NewRole, NewSession, NewUser, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake;

pub(super) const HOST: &str = lake::HOST;

pub(crate) struct GrantEnv {
    pub(crate) store: Store,
    pub(crate) server: TestServer,
    pub(crate) admin_token: String,
}

impl GrantEnv {
    pub(crate) async fn new(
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
            .build()
            .unwrap();
        let server = spawn_server(state).await;
        Self {
            store,
            server,
            admin_token,
        }
    }

    /// Creates a custom role in project `p1`.
    pub(crate) async fn create_role(&self, name: &str, title: &str, grants_json: &str) {
        let project: ProjectId = "p1".parse().unwrap();
        self.store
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

    /// Creates a user with `role_name` in project `p1` and returns a live Bearer session token.
    pub(crate) async fn session_for(&self, user_id: &str, role_name: &str) -> String {
        let project: ProjectId = "p1".parse().unwrap();
        let uid: UserId = user_id.parse().unwrap();
        let email = format!("{user_id}@example.test");
        self.store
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
        self.store
            .access()
            .memberships()
            .upsert(&project, &uid, role_name)
            .await
            .unwrap();
        let issued = SessionToken::generate();
        let digest = issued.sha256();
        let expires = future_timestamp(Duration::from_secs(3600));
        self.store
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

    /// Creates a signed-in user holding NO role in project `p1` (a stranger).
    pub(crate) async fn stranger_session(&self, user_id: &str) -> String {
        let uid: UserId = user_id.parse().unwrap();
        let email = format!("{user_id}@example.test");
        self.store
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
        let issued = SessionToken::generate();
        let digest = issued.sha256();
        let expires = future_timestamp(Duration::from_secs(3600));
        self.store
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

    pub(crate) async fn get_json(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let header = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = header
            .iter()
            .map(|h| ("authorization", h.as_str()))
            .collect();
        let res = self.server.request("GET", HOST, path, &headers).await;
        (res.status, res.json())
    }

    pub(super) async fn get_text(&self, path: &str, token: Option<&str>) -> (StatusCode, String) {
        let header = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = header
            .iter()
            .map(|h| ("authorization", h.as_str()))
            .collect();
        let res = self.server.request("GET", HOST, path, &headers).await;
        (res.status, String::from_utf8(res.body.to_vec()).unwrap())
    }

    pub(super) async fn post_json(
        &self,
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
            .send("POST", HOST, path, &headers, &body.to_string())
            .await;
        (res.status, res.json())
    }
}

fn future_timestamp(offset: Duration) -> Timestamp {
    let future = SystemTime::now()
        .checked_add(offset)
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap()
}

pub(super) fn result_ids(body: &Value) -> Vec<String> {
    body["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["_id"].as_str().unwrap().to_owned())
        .collect()
}

/// How long a listen test waits for an event.
pub(super) const WAIT: Duration = Duration::from_secs(3);

/// The event name and JSON data of one SSE block.
pub(super) fn parse_sse(block: &str) -> (String, Value) {
    let mut name = String::new();
    let mut data = Value::Null;
    for line in block.lines() {
        if let Some(value) = line.strip_prefix("event: ") {
            value.clone_into(&mut name);
        } else if let Some(value) = line.strip_prefix("data: ") {
            data = serde_json::from_str(value).unwrap();
        }
    }
    (name, data)
}

/// The next `mutation` event on `stream`, within [`WAIT`].
pub(super) async fn next_mutation(stream: &mut liberty_testkit::TestStream) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let block = stream
            .next_event(left)
            .await
            .expect("expected a mutation event");
        if block.starts_with(':') {
            continue;
        }
        let (name, data) = parse_sse(&block);
        if name == "mutation" {
            return data;
        }
    }
}
