//! Security and concurrency invariants for content-bound MCP services:
//! - Finding 1: own-draft `document.discard` pins `_rev` to close TOCTOU races.
//! - Finding 2: `document.discard` checks grants before authorship (no oracle).
//! - Finding 8a: content-only `Service::admit` blocks non-discovery admin reads.

mod discard;
mod explain;
mod system_guard;

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use liberty_core::{ContentMcpPolicy, DatasetScope, Rev};
use liberty_manage::{
    Error, Missing, Mode, Principal, ProjectIdentity, ProjectRole, Requirement, ValidationError,
    content,
};
use liberty_wire::actions::Action as WireAction;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, mcp, project_member};

const SHADOW_TS: &str =
    r#"{"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}"#;

type ApplyHook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

async fn seed_rev(
    pool: &PgPool,
    ds_id: i32,
    doc_id: &str,
    seq: i64,
    (txn_id, prev_rev, author, title): (&str, &str, &str, &str),
) {
    let body = json!({"_id": doc_id, "_type": "post", "_rev": txn_id, "title": title}).to_string();
    sqlx::query(
        "INSERT INTO public.documents (dataset_id, id, body, type, rev, created_at, updated_at, idx)
         VALUES ($1, $2, $3, 'post', $4, now(), now(), $5::jsonb)
         ON CONFLICT (dataset_id, id)
         DO UPDATE SET body = EXCLUDED.body, rev = EXCLUDED.rev, updated_at = now()",
    )
    .bind(ds_id)
    .bind(doc_id)
    .bind(&body)
    .bind(txn_id)
    .bind(SHADOW_TS)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.txn_docs (dataset_id, base_id, seq, doc_id, txn_id, prev_rev, committed_at, author)
         VALUES ($1, liberty_sql.base_id($2), $3, $2, $4, $5, now(), $6)",
    )
    .bind(ds_id)
    .bind(doc_id)
    .bind(seq)
    .bind(txn_id)
    .bind(prev_rev)
    .bind(author)
    .execute(pool)
    .await
    .unwrap();
}

async fn setup_member(lake: &Lake, user: &str, role: &str, policy: &str) -> (Principal, i32) {
    let principal = add_user(lake, user, &format!("{user}@example.com")).await;
    sqlx::query(
        "INSERT INTO public.memberships (project_id, user_id, role_name) VALUES ('p1', $1, $2)",
    )
    .bind(user)
    .bind(role)
    .execute(lake.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE projects SET content_mcp_policy = $1 WHERE project_id = 'p1'")
        .bind(policy)
        .execute(lake.pool())
        .await
        .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    let ds = lake.store().dataset(&scope).await.unwrap();
    (principal, ds.id)
}

struct DiscardReader {
    pool: PgPool,
    ds_id: i32,
    deny_writes: bool,
    before_apply: Arc<Mutex<Option<ApplyHook>>>,
}

impl DiscardReader {
    fn new(pool: PgPool, ds_id: i32, deny_writes: bool, hook: Option<ApplyHook>) -> Self {
        Self {
            pool,
            ds_id,
            deny_writes,
            before_apply: Arc::new(Mutex::new(hook)),
        }
    }
}

impl content::Reader for DiscardReader {
    fn read(
        &self,
        _identity: ProjectIdentity,
        _scope: DatasetScope,
        _read: content::Read,
    ) -> BoxFuture<'_, liberty_manage::Result<Value>> {
        Box::pin(async { Ok(json!(null)) })
    }

    fn write(
        &self,
        _identity: ProjectIdentity,
        _scope: DatasetScope,
        action: WireAction<Value, Value>,
        dry_run: bool,
        if_revision: Option<Rev>,
    ) -> BoxFuture<'_, liberty_manage::Result<Value>> {
        let (pool, ds_id, deny) = (self.pool.clone(), self.ds_id, self.deny_writes);
        let hook = (!dry_run)
            .then(|| self.before_apply.lock().unwrap().take())
            .flatten();
        Box::pin(async move {
            if deny {
                return Err(Error::Forbidden {
                    missing: Requirement::ContentWrite(ContentMcpPolicy::Drafts),
                });
            }
            if let Some(hook) = hook {
                hook().await;
            }
            let target = match action {
                WireAction::Discard(d) => d.draft_id.or(d.version_id).unwrap().to_string(),
                WireAction::VersionDiscard(d) => d.version_id.to_string(),
                other => panic!("unexpected test action: {other:?}"),
            };
            if dry_run {
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM public.documents WHERE dataset_id = $1 AND id = $2)",
                )
                .bind(ds_id)
                .bind(&target)
                .fetch_one(&pool)
                .await
                .unwrap();
                return exists
                    .then(|| json!({}))
                    .ok_or(Error::NotFound(Missing::Document));
            }
            let deleted = sqlx::query(
                "DELETE FROM public.documents
                  WHERE dataset_id = $1 AND id = $2 AND ($3::text IS NULL OR rev = $3)",
            )
            .bind(ds_id)
            .bind(&target)
            .bind(if_revision.as_ref().map(Rev::as_str))
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected();
            if deleted == 0 {
                return Err(ValidationError::Field {
                    field: "arguments",
                    reason: "revision conflict".to_owned(),
                }
                .into());
            }
            Ok(json!({}))
        })
    }
}

/// Finding 8a: a content-bound `Service` refuses non-discovery admin reads in
/// `Service::admit`, while still admitting selected-project discovery reads.
#[sqlx::test(migrations = false)]
async fn content_service_blocks_non_discovery_admin_reads_in_admit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin = Principal::Robot("admin".parse().unwrap());
    let lake = Lake::with_principals(
        pool,
        connect,
        &[(
            admin.clone(),
            project_member("p1", &[ProjectRole::Administrator]),
        )],
    )
    .await;
    let service = lake.service().with_project_reads(
        content::Selection::Local("p1".parse().unwrap()),
        lake.store(),
        DiscardReader::new(lake.pool().clone(), 1, false, None),
    );
    let ctx = mcp(&admin);
    for (cmd, input) in [
        ("token.list", json!({"project": "p1"})),
        ("member.list", json!({"project": "p1"})),
        ("hook.list", json!({"project": "p1"})),
        ("invite.list", json!({"project": "p1"})),
        ("cors.list", json!({"project": "p1"})),
        ("role.list", json!({"project": "p1"})),
        ("audit.list", json!({"project": "p1"})),
        ("project.overview", json!({"project": "p1"})),
        ("project.list", json!({})),
        ("org.list", json!({})),
    ] {
        let err = service
            .run_named(&ctx, cmd, input, Mode::Apply, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotOffered { .. }), "{cmd}: {err:?}");
    }
    for (cmd, input) in [
        ("project.get", json!({"project": "p1"})),
        ("dataset.list", json!({"project": "p1"})),
        (
            "schema.list",
            json!({"project": "p1", "dataset": "production"}),
        ),
    ] {
        let res = service.run_named(&ctx, cmd, input, Mode::Apply, None).await;
        assert!(
            !matches!(res, Err(Error::NotOffered { .. })),
            "{cmd}: {res:?}"
        );
    }
}
