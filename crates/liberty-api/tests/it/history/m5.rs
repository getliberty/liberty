//! M5-H3 history HTTP tests: release `schedule`/`unschedule` events over
//! `/events/documents/{id}` and 403 when lacking `Permission::History`
//! (`lastRevision` lives in `reads`, retention in `retention`).

use std::sync::Arc;

use http::StatusCode;
use liberty_auth::{
    AuthFuture, Authenticator, Credentials, Identity, ProjectReach, ReachFuture, Role, RoleName,
    User,
};
use liberty_core::{DatasetScope, EvaluationMemory, ProjectId, ReleaseId, Timestamp, api_version};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DatasetHandle, MutationBatch, NewRole,
    ReadAccess, ReleaseBatch, Store, WriteGrants,
};
use liberty_testkit::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) use super::support::wait_sequenced;
use super::support::{get, stable};
use crate::data::lake::{HOST, server, server_with, store};

const DOCUMENTS: &str = "/v2025-02-19/data/history/d1/documents";
const TXNS: &str = "/v2025-02-19/data/history/d1/transactions";
const EVENTS: &str = "/v2025-02-19/data/history/d1/events/documents";

pub(super) async fn ok_json(server: &TestServer, path: &str) -> Value {
    let (status, body) = get(server, path, true).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

pub(super) async fn open_ds(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (Store, DatasetHandle, PgPool) {
    let st = store(pool, connect, &[]).await;
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let ds = st.dataset(&scope).await.unwrap();
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect.clone());
    (st, ds, db)
}

pub(super) async fn commit_muts(
    st: &Store,
    ds: &DatasetHandle,
    txn: &str,
    author: &str,
    raw: &str,
) {
    let liberty_value::Value::Array(items) = raw.parse().unwrap() else {
        panic!("mutations must be an array");
    };
    let batch = MutationBatch::decode(items).unwrap();
    commit_body(st, ds, txn, author, CommitBody::Mutations(batch)).await;
}

async fn commit_body(st: &Store, ds: &DatasetHandle, txn: &str, author: &str, body: CommitBody) {
    let req = CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new(author),
        body,
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    };
    st.commit(ds, req).await.unwrap();
}

async fn commit_release(
    st: &Store,
    ds: &DatasetHandle,
    txn: &str,
    author: &str,
    action: ReleaseAction,
) {
    let body = CommitBody::Release(ReleaseBatch::new(vec![action]));
    commit_body(st, ds, txn, author, body).await;
}

/// Scheduling, unscheduling, and publishing a release via `CommitBody::Release`
/// emits `scheduleDocumentVersion` (`pending` -> `unscheduled` / `published`),
/// `unscheduleDocumentVersion`, `publishDocumentVersion` (`release.schedule`),
/// and release activity events over `/events/releases/{id}`.
#[sqlx::test]
async fn events_include_schedule_and_unschedule(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (st, ds, db) = open_ds(pool, &connect).await;
    let rel: ReleaseId = "r1".parse().unwrap();
    let at1: Timestamp = "2030-06-01T12:00:00Z".parse().unwrap();
    let at2: Timestamp = "2030-06-02T12:00:00Z".parse().unwrap();
    commit_release(
        &st,
        &ds,
        "t1",
        "u1",
        ReleaseAction::Create {
            release: rel.clone(),
            metadata: None,
        },
    )
    .await;
    commit_muts(
        &st,
        &ds,
        "t2",
        "u1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"post","n":1}}]"#,
    )
    .await;
    commit_release(
        &st,
        &ds,
        "t3",
        "u1",
        ReleaseAction::Schedule {
            release: rel.clone(),
            publish_at: at1,
        },
    )
    .await;
    commit_release(
        &st,
        &ds,
        "t4",
        "u2",
        ReleaseAction::Unschedule {
            release: rel.clone(),
            if_revision: None,
        },
    )
    .await;
    commit_release(
        &st,
        &ds,
        "t5",
        "u2",
        ReleaseAction::Schedule {
            release: rel.clone(),
            publish_at: at2,
        },
    )
    .await;
    wait_sequenced(&db).await;

    let srv = server(st.clone()).await;
    let pending = ok_json(&srv, &format!("{EVENTS}/versions.r1.a?limit=50")).await;
    assert_eq!(pending["events"]["versions.r1.a"][0]["state"], "pending");

    commit_release(
        &st,
        &ds,
        "t6",
        "u2",
        ReleaseAction::Publish {
            release: rel,
            if_revision: None,
        },
    )
    .await;
    wait_sequenced(&db).await;
    let ver_events = ok_json(&srv, &format!("{EVENTS}/versions.r1.a?limit=50")).await;
    insta::assert_json_snapshot!(stable(ver_events));

    let pub_events = ok_json(&srv, &format!("{EVENTS}/a?limit=50")).await;
    let pub_items = pub_events["events"]["a"].as_array().unwrap();
    assert_eq!(pub_items.len(), 1);
    assert_eq!(pub_items[0]["type"], "publishDocumentVersion");
    assert_eq!(pub_items[0]["publishCause"], "release.schedule");
    assert_eq!(pub_items[0]["releaseId"], "r1");
    let rel_events = ok_json(&srv, "/v2025-02-19/data/history/d1/events/releases/r1").await;
    let rel_types: Vec<&str> = rel_events["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(rel_types[0], "publishRelease");
    assert_eq!(rel_types.last().copied(), Some("createRelease"));
    assert_eq!(rel_events["nextCursor"], "");
}

#[derive(Debug)]
struct CustomRoleAuth(RoleName);

impl Authenticator for CustomRoleAuth {
    fn authenticate<'a>(
        &'a self,
        _project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        let out = match credentials {
            Credentials::Bearer(tok) if tok == "no-history-token" => Ok(Identity {
                user: Some(User::dev(
                    "u-reader",
                    "Reader",
                    "reader@example.test",
                    "test",
                )),
                role: Role::Viewer,
                role_names: [self.0.clone()].into(),
            }),
            _ => Ok(Identity::anonymous()),
        };
        Box::pin(std::future::ready(out))
    }

    /// This double lists no projects (history tests never list them).
    fn reach<'a>(&'a self, _credentials: &'a Credentials) -> ReachFuture<'a> {
        Box::pin(std::future::ready(Ok(ProjectReach::Nowhere)))
    }
}

/// A G1 custom role persisted in `public.roles` granting only `Permission::Read`
/// (no `Permission::History`) can read documents over `/data/doc`, and is denied
/// 403 `insufficientPermissionsError` on every history endpoint via G2a's
/// `history_access`.
#[sqlx::test]
async fn history_without_history_grant_is_403(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (st, ds, db) = open_ds(pool, &connect).await;
    let project: ProjectId = "p1".parse().unwrap();
    let role_name: RoleName = "reader-only".parse().unwrap();
    st.access()
        .roles()
        .upsert_custom(NewRole {
            project: &project,
            name: role_name.as_str(),
            title: "Reader Only",
            description: "Read-only role without history permission",
            grants_json: r#"[{"filter":"_id in path(\"**\")","permissions":["read"]}]"#,
        })
        .await
        .unwrap();
    commit_muts(
        &st,
        &ds,
        "tx1",
        "u1",
        r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#,
    )
    .await;
    wait_sequenced(&db).await;

    let srv = server_with(st, |b| b.auth(Arc::new(CustomRoleAuth(role_name)))).await;
    let header = ("authorization", "Bearer no-history-token");
    let doc_res = srv
        .request("GET", HOST, "/v2025-02-19/data/doc/d1/a", &[header])
        .await;
    assert_eq!(doc_res.status, StatusCode::OK, "custom role has read grant");

    for path in [
        format!("{DOCUMENTS}/a?lastRevision=true"),
        format!("{DOCUMENTS}/a?revision=tx1"),
        format!("{TXNS}?excludeContent=true"),
        format!("{TXNS}/a?excludeContent=true"),
        format!("{EVENTS}/a"),
        "/v2025-02-19/data/history/d1/events/releases/r1".to_owned(),
    ] {
        let res = srv.request("GET", HOST, &path, &[header]).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{path}");
        let text = String::from_utf8(res.body.to_vec()).unwrap();
        let json: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["error"]["type"], "insufficientPermissionsError");
        assert!(
            json["error"]["description"]
                .as_str()
                .unwrap()
                .contains("history")
        );
    }
}
