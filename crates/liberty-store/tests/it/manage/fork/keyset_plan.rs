//! Plan-regression test verifying HEAD and time-travel fork keyset seeks use
//! B-tree index seeks under PostgreSQL `force_generic_plan`.

use liberty_core::{AclMode, DatasetName, DatasetScope};
use liberty_store::{ManageCatalog, NewDataset};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_keyset_queries_use_btree_seek_under_generic_plan(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "big".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&src, AclMode::Public, "u1"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let ds_id = store.dataset(&src).await.unwrap().id;
    sqlx::query(
        "INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
         SELECT $1, doc_id, 'post', 'r1', now(), now(), b::text, liberty_sql.shadow(b)
         FROM generate_series(1, 2000) g,
         LATERAL (SELECT 'doc-' || lpad(g::text, 5, '0') AS doc_id) d,
         LATERAL jsonb_build_object('_id', d.doc_id, '_type', 'post', '_rev', 'r1',
                                    '_createdAt', '2026-01-01T00:00:00Z',
                                    '_updatedAt', '2026-01-01T00:00:00Z') b",
    )
    .bind(ds_id)
    .execute(&raw)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.txn_docs (dataset_id, base_id, seq, doc_id, txn_id, prev_rev, committed_at)
         SELECT $1, 'doc-' || lpad(g::text, 5, '0'), g, 'doc-' || lpad(g::text, 5, '0'), 'r1', '', now()
         FROM generate_series(1, 2000) g",
    )
    .bind(ds_id)
    .execute(&raw)
    .await
    .unwrap();
    sqlx::query("ANALYZE public.documents, public.txn_docs")
        .execute(&raw)
        .await
        .unwrap();

    let mut conn = raw.acquire().await.unwrap();
    sqlx::query("SET plan_cache_mode = force_generic_plan")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(
        "PREPARE head_seek (text[], text, int, text, bigint) AS
         SELECT doc.id, doc.body
         FROM public.projects p
         JOIN public.live_datasets s ON s.project_id = p.project_id AND s.dataset_id = $3
         JOIN public.documents doc ON doc.dataset_id = s.dataset_id
         WHERE p.project_id = ANY($1) AND p.project_id = $2
           AND doc.id > $4
         ORDER BY doc.id ASC
         LIMIT $5",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let head_plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) EXECUTE head_seek(ARRAY['{}'], '{}', {ds_id}, '', 256)",
        w.a1, w.a1
    )))
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let head_plan = head_plan.join("\n");
    assert!(
        head_plan.contains("documents_pkey") && head_plan.contains("id > $4"),
        "expected B-tree keyset seek on documents_pkey:\n{head_plan}"
    );

    sqlx::raw_sql(
        "PREPARE tt_seek (text[], text, int, bigint, timestamptz, text, text, bigint) AS
         SELECT DISTINCT ON (w.base_id, w.doc_id)
                w.base_id, w.doc_id, w.seq, w.txn_id
         FROM public.projects p
         JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
         JOIN public.txn_docs w ON w.dataset_id = d.dataset_id
         WHERE p.project_id = ANY($1) AND p.project_id = $2
           AND w.seq <= $4
           AND ($5::timestamptz IS NULL OR w.committed_at <= $5)
           AND (w.base_id, w.doc_id) > ($6, $7)
         ORDER BY w.base_id ASC, w.doc_id ASC, w.seq DESC
         LIMIT $8",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let tt_plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) EXECUTE tt_seek(ARRAY['{}'], '{}', {ds_id}, 2000, NULL, '', '', 256)",
        w.a1, w.a1
    )))
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let tt_plan = tt_plan.join("\n");
    assert!(
        tt_plan.contains("txn_docs_doc_seq")
            && tt_plan.contains("ROW(base_id, doc_id) > ROW($6, $7)"),
        "expected B-tree keyset seek on txn_docs_doc_seq:\n{tt_plan}"
    );
}
