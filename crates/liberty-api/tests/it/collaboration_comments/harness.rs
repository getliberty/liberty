//! Shared HTTP test harness and SSE helpers for Comments v2 integration tests.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_api::telemetry::Telemetry;
use liberty_auth::{
    AccessGenerations, AnyOf, SessionAuthenticator, SessionToken, TokenAuthenticator,
};
use liberty_core::{AclMode, AuthLimits, DatasetScope, Limits, ProjectId, Timestamp, UserId};
use liberty_store::{NewProject, NewRole, NewSession, NewUser, Store, StoreOptions};
use liberty_testkit::{
    CapturingRecorder, TestServer, TestStream, builder_with_store, spawn_server,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) const P1_HOST: &str = "p1.localhost";
pub(super) const P2_HOST: &str = "p2.localhost";
pub(super) const GLOBAL_HOST: &str = "localhost";
pub(super) const QS_P1: &str = "organizationId=default&resourceType=dataset&resourceId=p1.d1";
pub(super) const QS_P2: &str = "organizationId=default&resourceType=dataset&resourceId=p2.d1";
pub(super) const WAIT: Duration = Duration::from_secs(3);

pub(super) struct CollabEnv {
    pub(super) store: Store,
    pub(super) pool: PgPool,
    pub(super) server: TestServer,
    pub(super) generations: AccessGenerations,
}

impl CollabEnv {
    pub(super) async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        Self::with_telemetry(pool, connect, Telemetry::disabled()).await
    }

    /// [`Self::new`], its server recording into the returned recorder.
    pub(super) async fn recorded(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
    ) -> (Self, Arc<CapturingRecorder>) {
        let recorder = Arc::new(CapturingRecorder::default());
        let telemetry = Telemetry::new(recorder.clone(), Limits::DEFAULT.telemetry);
        (
            Self::with_telemetry(pool, connect, telemetry).await,
            recorder,
        )
    }

    async fn with_telemetry(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        telemetry: Telemetry,
    ) -> Self {
        let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
        let store_pool = pool.connect_lazy_with(connect.clone());
        let opts = StoreOptions::TEST;
        let store = Store::from_pool(store_pool, opts).unwrap();
        store.migrate().await.unwrap();

        for (pid, name) in [("p1", "Project 1"), ("p2", "Project 2")] {
            let proj = NewProject::in_default_organization(pid.parse().unwrap(), name);
            store.catalog().upsert_project(&proj).await.unwrap();
            let scope = DatasetScope {
                project: pid.parse().unwrap(),
                dataset: "d1".parse().unwrap(),
            };
            store
                .catalog()
                .create_dataset(&scope, AclMode::Private, None, "seed")
                .await
                .unwrap();
        }

        let auth_limits = AuthLimits {
            access_pass_budget: Duration::from_secs(60),
            ..AuthLimits::DEFAULT
        };
        let generations = AccessGenerations::new(store.catalog().clone(), &auth_limits);
        let sessions = SessionAuthenticator::new(store.clone(), &auth_limits)
            .with_generations(generations.clone());
        let tokens = TokenAuthenticator::new(store.catalog().clone(), &auth_limits)
            .with_generations(generations.clone());
        let auth = Arc::new(AnyOf::new(sessions, tokens));
        let state = builder_with_store(store.clone())
            .auth(auth)
            .telemetry(telemetry)
            .build()
            .unwrap();
        let server = spawn_server(state).await;
        Self {
            store,
            pool: raw,
            server,
            generations,
        }
    }

    pub(super) async fn create_session(
        &self,
        user_id: &str,
        memberships: &[(&str, &str)],
    ) -> String {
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
        for (pid, role) in memberships {
            let project: ProjectId = pid.parse().unwrap();
            self.store
                .access()
                .memberships()
                .upsert(&project, &uid, role)
                .await
                .unwrap();
        }
        let issued = SessionToken::generate();
        let digest = issued.sha256();
        let future = SystemTime::now()
            .checked_add(Duration::from_secs(3600))
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap();
        let expires = Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap();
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

    pub(super) async fn create_role(&self, project: &str, name: &str, grants_json: &str) {
        let project: ProjectId = project.parse().unwrap();
        self.store
            .access()
            .roles()
            .upsert_custom(NewRole {
                project: &project,
                name,
                title: name,
                description: "",
                grants_json,
            })
            .await
            .unwrap();
    }

    pub(super) async fn req<'a>(
        &self,
        method: &str,
        host: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Option<&'a Value>>,
    ) -> (StatusCode, Value) {
        let auth = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> =
            auth.iter().map(|h| ("authorization", h.as_str())).collect();
        let res = match body.into() {
            Some(val) => {
                self.server
                    .send(method, host, path, &headers, &val.to_string())
                    .await
            }
            None => self.server.request(method, host, path, &headers).await,
        };
        let json = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        (res.status, json)
    }
}

pub(super) fn msg(text: &str) -> Value {
    json!([{
        "_type": "block",
        "_key": "m1",
        "children": [{"_type": "span", "_key": "s1", "text": text}]
    }])
}

fn parse_sse(block: &str) -> (String, Value) {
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

pub(super) async fn next_event_named(stream: &mut TestStream, want: &str) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let block = stream.next_event(left).await?;
        if block.starts_with(':') {
            continue;
        }
        let (name, data) = parse_sse(&block);
        if name == want {
            return Some(data);
        }
    }
}
