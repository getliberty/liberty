//! Shared fixtures and HTTP helpers for the GraphQL API integration tests.

use std::sync::Arc;

use http::StatusCode;
use liberty_api::AppStateBuilder;
use liberty_auth::{AnyOf, SessionAuthenticator, TokenAuthenticator};
use liberty_core::{AuthLimits, Limits, ProjectId};
use liberty_store::{NewRole, Store};
use liberty_testkit::{TestResponse, TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake;
use crate::grants_write::fixture::session_in;

pub(super) const HOST: &str = lake::HOST;
pub(super) const BLOG_SPEC: &str =
    include_str!("../../../../liberty-graphql/tests/specs/blog.json");

pub(super) const BLOG_DOCS: &[&str] = &[
    r#"{"_id":"author-1","_type":"author","name":"Ada Lovelace","email":"ada@example.test","active":true}"#,
    r#"{"_id":"author-2","_type":"author","name":"Grace Hopper","email":"grace@example.test","active":true}"#,
    r#"{"_id":"post-1","_type":"blog.post","title":"First Post","views":42,"rating":4.5,"author":{"_type":"reference","_ref":"author-1"},"tags":["rust","lake"]}"#,
    r#"{"_id":"post-2","_type":"blog.post","title":"Second Post","views":10,"rating":3.0,"author":{"_type":"reference","_ref":"author-2"},"tags":["graphql"]}"#,
    r#"{"_id":"drafts.post-1","_type":"blog.post","title":"First Post (Draft)","views":99,"rating":5.0,"author":{"_type":"reference","_ref":"author-1"},"tags":["rust","draft"]}"#,
];

/// A server over `store` that knows the administrator token, with the
/// management pipeline bound: deploys run through it, as under
/// `liberty serve`.
pub(super) async fn server(store: Store) -> TestServer {
    lake::server_with(store, managed).await
}

/// `state` with the management pipeline bound.
pub(super) fn managed(state: AppStateBuilder) -> AppStateBuilder {
    state.management(&Limits::DEFAULT).unwrap()
}

pub(super) fn blog_spec_value() -> Value {
    serde_json::from_str(BLOG_SPEC).expect("blog.json is valid JSON")
}

pub(super) fn deploy_body(enable_playground: bool, schema: &Value) -> Value {
    json!({
        "enablePlayground": enable_playground,
        "schema": schema,
    })
}

pub(super) async fn send_json(
    server: &TestServer,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> TestResponse {
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(auth) = auth.as_deref() {
        headers.push(("authorization", auth));
    }
    match body {
        Some(value) => {
            headers.push(("content-type", "application/json"));
            server
                .send(method, HOST, path, &headers, &value.to_string())
                .await
        }
        None => server.request(method, HOST, path, &headers).await,
    }
}

pub(super) async fn deploy_blog(
    server: &TestServer,
    dataset: &str,
    tag: &str,
    token: &str,
    enable_playground: bool,
) -> TestResponse {
    let path = format!("/v2025-09-19/apis/graphql/{dataset}/{tag}");
    let body = deploy_body(enable_playground, &blog_spec_value());
    let res = send_json(server, "PUT", &path, Some(token), Some(&body)).await;
    assert_eq!(res.status, StatusCode::OK, "deploy failed: {:?}", res.body);
    res
}

pub(super) async fn graphql_post(
    server: &TestServer,
    path: &str,
    token: Option<&str>,
    query: &str,
    variables: Option<Value>,
) -> (StatusCode, Value) {
    let mut body = json!({ "query": query });
    if let Some(vars) = variables {
        body["variables"] = vars;
    }
    let res = send_json(server, "POST", path, token, Some(&body)).await;
    let json = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
    (res.status, json)
}

pub(super) struct GrantGraphqlEnv {
    pub(super) store: Store,
    pub(super) server: TestServer,
    pub(super) admin_token: String,
}

impl GrantGraphqlEnv {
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
        let state = managed(builder_with_store(store.clone()).auth(auth))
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

    pub(super) async fn session_for(&self, user_id: &str, role_name: &str) -> String {
        let project: ProjectId = "p1".parse().unwrap();
        self.session_for_project(&project, user_id, role_name).await
    }

    pub(super) async fn session_for_project(
        &self,
        project: &ProjectId,
        user_id: &str,
        role_name: &str,
    ) -> String {
        session_in(&self.store, project, user_id, role_name).await
    }
}
