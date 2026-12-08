//! Document fetch by id: request order, omissions, all versions, access,
//! and the dataset lookup folded into the same statement.
//!
//! - `order`: results in request order, omissions, all versions.
//! - `access`: what the caller's access and the dataset's current ACL omit.
//! - here: the shared helpers, and the fetch statement's plan.

mod access;
mod order;

use liberty_core::AclMode;
use liberty_store::{FetchRequest, Fetched, OmitReason, RequestedId, Store};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, doc, source, store};

/// Imports one document per id into `p1.d1` (ACL `acl`).
async fn seeded(store: &Store, acl: AclMode, ids: &[&str]) -> liberty_store::DatasetHandle {
    let handle = dataset(store, acl).await;
    let docs = ids.iter().map(|id| doc(id, "")).collect();
    store.import(&handle, source(docs), "seed").await.unwrap();
    handle
}

fn request(ids: &[&str], include_all_versions: bool) -> FetchRequest {
    FetchRequest {
        ids: ids.iter().map(|id| RequestedId::parse(id)).collect(),
        include_all_versions,
    }
}

/// `("found", id)` or `("existence"|"permission", id)`, in result order;
/// found bodies are checked to be the stored document of that id.
fn summary(fetched: &[Fetched]) -> Vec<(&'static str, String)> {
    fetched
        .iter()
        .map(|entry| match entry {
            Fetched::Found { id, body } => {
                let id = id.to_string();
                assert!(body.as_json().contains(&format!(r#""_id":"{id}""#)));
                ("found", id)
            }
            Fetched::Omitted { id, reason } => match reason {
                OmitReason::Existence => ("existence", id.clone()),
                OmitReason::Permission => ("permission", id.clone()),
            },
        })
        .collect()
}

fn expect(rows: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    rows.iter()
        .map(|(kind, id)| (*kind, (*id).to_owned()))
        .collect()
}

/// The fetch statement, as the store runs it.
const FETCH_SQL: &str = include_str!("../../src/documents/fetch.sql");

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_plan_scopes_both_index_scans_to_the_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    // Many datasets holding the same ids: unfenced, the planner hash-joins
    // the matching rows of all of them.
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    for sql in [
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         SELECT 'p1', 'x' || g, 'public', 'u' FROM generate_series(1, 50) g",
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         SELECT d.dataset_id, p || 'doc' || g, 't', 'r', b::text, liberty_sql.shadow(b), now(), now()
         FROM datasets d, generate_series(1, 400) g, unnest(ARRAY['', 'drafts.']) p,
         LATERAL jsonb_build_object('_id', p || 'doc' || g, '_type', 't', '_rev', 'r',
                                    '_createdAt', 'x', '_updatedAt', 'x') b",
        "ANALYZE datasets, documents",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    // The custom plan (parameters known), then the generic plan a cached
    // prepared statement may switch to: both must keep the fence.
    let custom: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) {FETCH_SQL}"
    )))
    .bind("p1")
    .bind("d1")
    .bind(["doc5", "doc7", "drafts.doc9"])
    .bind(["doc5"])
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_scoped(&custom.join("\n"));
    let prepare = format!("PREPARE fetch_docs AS {FETCH_SQL}");
    for sql in ["SET plan_cache_mode = force_generic_plan", prepare.as_str()] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    let generic: Vec<String> = sqlx::query_scalar(
        "EXPLAIN (COSTS OFF) EXECUTE fetch_docs('p1', 'd1', '{doc5,doc7,drafts.doc9}', '{doc5}')",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let generic = generic.join("\n");
    assert!(generic.contains("$1"), "not the generic plan:\n{generic}");
    assert_scoped(&generic);
}

/// Both index scans carry `dataset_id` in their condition; no hash join.
/// The statement joins the `live_datasets` view, which PostgreSQL inlines:
/// the plan names its base table `datasets` (with the view's
/// `deleted_at IS NULL` as a filter) and is otherwise the plan of a join on
/// the table with its own predicate (compared when the statement moved to
/// the view, audit row `store/fetch-live-datasets`).
fn assert_scoped(plan: &str) {
    for index in ["documents_pkey", "documents_base"] {
        let scan = plan
            .split_once(&format!("Bitmap Index Scan on {index}"))
            .and_then(|(_, rest)| rest.lines().nth(1))
            .unwrap_or_else(|| panic!("no scan on {index}:\n{plan}"));
        assert!(
            scan.contains("Index Cond: ((dataset_id = datasets.dataset_id)"),
            "{index} is not scoped to the dataset:\n{plan}"
        );
    }
    assert!(plan.contains("Filter: ((deleted_at IS NULL)"), "{plan}");
    assert!(!plan.contains("Hash"), "{plan}");
}
