//! Inputs, a key file, a resolver and readers shared by the `hooks` tests.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::{BoxFuture, ready};
use liberty_manage::hooks::{Create, Delete, List, Update};
use liberty_manage::secrets::LocalKeyFile;
use liberty_manage::webhook::{HostResolver, LookupFailure};
use liberty_manage::{ProjectRole, Service};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) use crate::fake::applied;
use crate::fake::{Lake, project_member};

/// A resolver with fixed answers; any other name has no address.
#[derive(Default)]
pub(crate) struct Names(HashMap<&'static str, Vec<IpAddr>>);

impl Names {
    pub(super) fn with(mut self, host: &'static str, addresses: &[&str]) -> Self {
        let parsed = addresses.iter().map(|a| a.parse().unwrap()).collect();
        self.0.insert(host, parsed);
        self
    }
}

impl HostResolver for Names {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
    ) -> BoxFuture<'a, std::result::Result<Vec<IpAddr>, LookupFailure>> {
        let found = self.0.get(host).cloned().ok_or(LookupFailure::NoAddress);
        Box::pin(ready(found))
    }
}

/// A key file of one key in `dir`, as `liberty` reads it.
pub(super) fn keys(dir: &std::path::Path) -> Arc<LocalKeyFile> {
    let path = dir.join("keys");
    let mut text = String::new();
    writeln!(text, "k1 {}", STANDARD.encode([0x42; 32])).unwrap();
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    Arc::new(LocalKeyFile::open(&path).unwrap())
}

/// The resolver of every test: `hooks.example.test` is public,
/// `internal.example.test` is private.
pub(crate) fn names() -> Arc<Names> {
    Arc::new(
        Names::default()
            .with("hooks.example.test", &["93.184.215.14"])
            .with("internal.example.test", &["93.184.215.14", "10.1.2.3"]),
    )
}

/// A service over `lake` with keys in `dir`, its key registered as the
/// active key, and the test resolver. The key is seeded, not rotated in,
/// so the audit log holds only the test's own commands (`key.rotate` is
/// the `keys` tests).
pub(super) async fn service(lake: &Lake, dir: &std::path::Path) -> Service {
    sqlx::query("INSERT INTO key_registry (key_id, state) VALUES ('k1', 'active')")
        .execute(lake.pool())
        .await
        .unwrap();
    lake.service().with_keys(keys(dir)).with_resolver(names())
}

/// A store where robot `admin` administers `p1`.
pub(crate) async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    Lake::new(pool, connect, &[("admin", admin)]).await
}

/// A valid `hook.create` body for `project`, with `patch` merged in.
pub(super) fn body(project: &str, patch: Value) -> Value {
    let mut body = json!({
        "project": project, "name": "Deploy", "dataset": "production",
        "url": "https://hooks.example.test/in", "api_version": "v2021-03-25",
        "rule": {"on": ["create", "update"], "filter": "_type == \"post\"",
                 "projection": "{_id, title}"},
    });
    if let (Value::Object(body), Value::Object(patch)) = (&mut body, patch) {
        body.extend(patch);
    }
    body
}

pub(crate) fn create(project: &str, patch: Value) -> Create {
    serde_json::from_value(body(project, patch)).unwrap()
}

pub(crate) fn update(project: &str, hook: &str, patch: Value) -> Update {
    let mut body = json!({"project": project, "hook": hook});
    if let (Value::Object(body), Value::Object(patch)) = (&mut body, patch) {
        body.extend(patch);
    }
    serde_json::from_value(body).unwrap()
}

pub(super) fn delete(project: &str, hook: &str) -> Delete {
    Delete {
        project: project.parse().unwrap(),
        hook: hook.parse().unwrap(),
    }
}

pub(super) fn list(project: &str) -> List {
    List {
        project: project.parse().unwrap(),
    }
}

/// A stored hook: project, name, live, sealed secret, sealed headers.
type StoredRow = (String, String, bool, Option<Vec<u8>>, Option<Vec<u8>>);

/// Every stored hook as `<project> <name> <live>`, and whether any sealed
/// column holds the bytes of `text`.
pub(super) async fn stored(lake: &Lake, text: &str) -> (Vec<String>, bool) {
    let rows: Vec<StoredRow> = sqlx::query_as(
        "SELECT project_id, name, deleted_at IS NULL, secret_sealed, headers_sealed
         FROM webhooks ORDER BY created_at, webhook_id",
    )
    .fetch_all(lake.pool())
    .await
    .unwrap();
    let needle = text.as_bytes();
    let leaked = rows.iter().any(|(_, _, _, secret, headers)| {
        [secret, headers]
            .into_iter()
            .flatten()
            .any(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
    });
    let hooks = rows
        .into_iter()
        .map(|(project, name, live, _, _)| format!("{project} {name} {live}"))
        .collect();
    (hooks, leaked)
}
