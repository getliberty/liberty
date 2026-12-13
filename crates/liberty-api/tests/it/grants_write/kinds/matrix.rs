//! The matrix's callers (one token per role, by session or robot), its
//! documents, and its two verdicts: allowed, or refused with nothing
//! changed.

use http::StatusCode;
use liberty_core::ProjectId;
use liberty_store::RobotResourceKind;
use liberty_testkit::seed_robot_token;
use serde_json::{Value, json};

use crate::grants_write::fixture::{MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

/// The filter every role of the matrix holds its permissions under.
const NEWS: &str = r#"section == "news""#;

/// How a caller of the matrix authenticates.
#[derive(Clone, Copy)]
pub(super) enum Source {
    Session,
    Robot,
}

impl Source {
    /// Both sources, for a matrix that runs once per source.
    pub(super) const BOTH: [Self; 2] = [Self::Session, Self::Robot];

    /// `name` made unique to this source, so both runs share a database.
    pub(super) fn id(self, name: &str) -> String {
        match self {
            Self::Session => format!("s-{name}"),
            Self::Robot => format!("r-{name}"),
        }
    }
}

/// One token per role of the matrix: `writer` holds `create` and
/// `update`, `creator` only `create`, `updater` only `update`; all three
/// read and write only documents in [`NEWS`].
pub(super) struct Callers {
    pub(super) writer: String,
    pub(super) creator: String,
    pub(super) updater: String,
}

impl Callers {
    pub(super) async fn new(env: &WriteGrantEnv, source: Source) -> Self {
        for (name, permissions) in [
            ("news-writer", json!(["read", "create", "update"])),
            ("news-creator", json!(["read", "create"])),
            ("news-updater", json!(["read", "update"])),
        ] {
            let grants = json!([{"filter": NEWS, "permissions": permissions}]);
            env.create_role(name, name, &grants.to_string()).await;
        }
        Self {
            writer: token(env, source, "news-writer").await,
            creator: token(env, source, "news-creator").await,
            updater: token(env, source, "news-updater").await,
        }
    }
}

/// A token of `source` whose only role is `role`.
async fn token(env: &WriteGrantEnv, source: Source, role: &str) -> String {
    match source {
        Source::Session => env.session_for(&format!("u-{role}"), role).await,
        Source::Robot => {
            let project: ProjectId = "p1".parse().unwrap();
            let (id, token) = seed_robot_token(&env.store, &project, "viewer", role).await;
            env.store
                .access()
                .robot_memberships()
                .upsert(&id, RobotResourceKind::Project, project.as_str(), &[role])
                .await
                .unwrap();
            token.expose().to_owned()
        }
    }
}

/// A news document `id` of `_type` `post` in `section`.
pub(super) fn doc(id: &str, section: &str) -> Value {
    json!({"_id": id, "_type": "post", "section": section, "title": "v1"})
}

/// Writes `docs` as the administrator.
pub(super) async fn seed(env: &WriteGrantEnv, docs: &[Value]) {
    let mutations: Vec<Value> = docs
        .iter()
        .map(|doc| json!({"createOrReplace": doc}))
        .collect();
    let body = json!({ "mutations": mutations });
    let (status, response) = env.post(MUTATE_D1, Some(&env.admin_token), &body).await;
    assert_eq!(status, StatusCode::OK, "{response}");
}

/// `body` on `path` as `token` succeeds.
pub(super) async fn allowed(env: &WriteGrantEnv, path: &str, token: &str, body: Value) {
    let (status, response) = env.post(path, Some(token), &body).await;
    assert_eq!(status, StatusCode::OK, "{body} -> {response}");
}

/// `body` on `path` as `token` is refused for a missing permission, and
/// every document in `unchanged` still reads as it did before.
pub(super) async fn refused(
    env: &WriteGrantEnv,
    path: &str,
    token: &str,
    body: Value,
    unchanged: &[&str],
) {
    let before = snapshot(env, unchanged).await;
    let (status, response) = env.post(path, Some(token), &body).await;
    assert_insufficient_permissions(status, &response);
    assert_eq!(snapshot(env, unchanged).await, before, "{body}");
}

async fn snapshot(env: &WriteGrantEnv, ids: &[&str]) -> Vec<Value> {
    let mut docs = Vec::with_capacity(ids.len());
    for id in ids {
        docs.push(env.doc_raw("d1", id).await);
    }
    docs
}
