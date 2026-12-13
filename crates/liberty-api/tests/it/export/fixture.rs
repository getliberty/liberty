//! Shared fixture helpers for `/data/export` integration tests.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_auth::{AnyOf, SessionAuthenticator, SessionToken, TokenAuthenticator};
use liberty_core::{AuthLimits, ProjectId, Timestamp, UserId};
use liberty_store::{NewRole, NewSession, NewUser, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::Value;

use crate::data::lake;

pub(super) const HOST: &str = lake::HOST;
pub(super) const BASE: &str = "/v2025-02-19/data/export/d1";

pub(super) const MIXED_DOCS: &[&str] = &[
    r#"{"_id":"art-1","_type":"article","title":"First","tags":["open"]}"#,
    r#"{"_id":"art-2","_type":"article","title":"Second","tags":["closed"]}"#,
    r#"{"_id":"author-1","_type":"author","name":"Ada","tags":["open"]}"#,
    r#"{"_id":"drafts.art-1","_type":"article","title":"Draft First","tags":["open"]}"#,
    r#"{"_id":"versions.r1.art-1","_type":"article","title":"Release First","tags":["open"]}"#,
    r#"{"_id":"_.releases.r1","_type":"system.release","name":"r1"}"#,
];

pub(super) fn ndjson_lines(body: &str) -> Vec<Value> {
    if body.is_empty() {
        return Vec::new();
    }
    assert!(
        body.ends_with('\n'),
        "non-empty NDJSON body must end with newline: {body:?}"
    );
    body.lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON line"))
        .collect()
}

pub(super) fn line_ids(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["_id"].as_str().expect("document line has _id"))
        .collect()
}

pub(super) async fn get_export(
    server: &TestServer,
    host: &str,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, Option<String>, String) {
    let auth = token.map(|t| format!("Bearer {t}"));
    let headers: Vec<(&str, &str)> = auth
        .iter()
        .map(|value| ("authorization", value.as_str()))
        .collect();
    let res = server.request("GET", host, path, &headers).await;
    let content_type = res
        .headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let text = String::from_utf8(res.body.to_vec()).expect("UTF-8 body");
    (res.status, content_type, text)
}

pub(super) async fn create_role(store: &Store, name: &str, grants_json: &str) {
    let project: ProjectId = "p1".parse().unwrap();
    store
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

pub(super) async fn create_session(store: &Store, user_id: &str, role_name: &str) -> String {
    let project: ProjectId = "p1".parse().unwrap();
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
        .upsert(&project, &uid, role_name)
        .await
        .unwrap();
    let issued = SessionToken::generate();
    let digest = issued.sha256();
    let future = SystemTime::now()
        .checked_add(Duration::from_secs(3600))
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    let expires = Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap();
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

pub(super) async fn grant_server(store: Store) -> TestServer {
    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let auth = Arc::new(AnyOf::new(sessions, tokens));
    let state = builder_with_store(store).auth(auth).build().unwrap();
    spawn_server(state).await
}
