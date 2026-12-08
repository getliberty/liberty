//! The asset catalog's query plans, custom and generic (the plans a cached
//! prepared statement may switch to), over a catalog big enough that a
//! wrong plan shows: 50 datasets of 400 documents (half of them asset
//! documents), 5,000 stored blobs claimed by the project, a third of the
//! claims old.

use liberty_core::AclMode;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, store};

/// The statements, as the store runs them.
const LOOKUP_SQL: &str = include_str!("../../../src/assets/lookup.sql");
const CANDIDATES_SQL: &str = include_str!("../../../src/assets/gc_candidates.sql");
const RECHECK_SQL: &str = include_str!("../../../src/assets/gc_recheck.sql");

const PURGE_CANDIDATES: &str = include_str!("../../../src/manage/purge/claim_candidates.sql");
const PURGE_RELEASE: &str = include_str!("../../../src/manage/purge/release_claim.sql");

fn grace() -> sqlx::postgres::types::PgInterval {
    sqlx::postgres::types::PgInterval::try_from(std::time::Duration::from_hours(24)).unwrap()
}

/// A connection to a catalog of the size above.
pub(crate) async fn catalog(pool: PgPoolOptions, connect: &PgConnectOptions) -> sqlx::PgConnection {
    let store = store(pool, connect);
    dataset(&store, AclMode::Public).await;
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    for sql in [
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         SELECT 'p1', 'x' || g, 'public', 'u' FROM generate_series(1, 50) g",
        "INSERT INTO asset_blobs (sha256, sha1, size, stored_at)
         SELECT sha256(int4send(g)), substr(sha256(int8send(g::int8)), 1, 20), g, now()
         FROM generate_series(1, 5000) g",
        "INSERT INTO asset_claims (project_id, sha256, last_claimed)
         SELECT 'p1', sha256(int4send(g)), now() - make_interval(days => g % 3 * 20)
         FROM generate_series(1, 5000) g",
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         SELECT d.dataset_id, doc.id, doc.type, 'r', b::text, liberty_sql.shadow(b), now(), now()
         FROM datasets d, generate_series(1, 400) g,
         LATERAL (SELECT CASE WHEN g % 2 = 0
                    THEN 'image-' || encode(substr(sha256(int8send((g * 7 + d.dataset_id)::int8)), 1, 20), 'hex') || '-1x1-png'
                    ELSE 'doc' || g END AS id,
                  CASE WHEN g % 2 = 0 THEN 'sanity.imageAsset' ELSE 't' END AS type) doc,
         LATERAL jsonb_build_object('_id', doc.id, '_type', doc.type, '_rev', 'r',
                                    '_createdAt', 'x', '_updatedAt', 'x') b",
        "ANALYZE datasets, documents, asset_blobs, asset_claims",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    conn
}

/// The plan of `execute` (an `EXECUTE` of `name`, prepared from `sql`)
/// under `plan_cache_mode = force_generic_plan`.
pub(crate) async fn generic_plan(
    conn: &mut sqlx::PgConnection,
    name: &str,
    sql: &str,
    execute: &str,
) -> String {
    let prepare = format!("PREPARE {name} AS {sql}");
    for sql in ["SET plan_cache_mode = force_generic_plan", prepare.as_str()] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) {execute}"
    )))
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("$1"), "not the generic plan:\n{plan}");
    plan
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lookup_plan_probes_unique_indexes_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = catalog(pool, &connect).await;
    let custom: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) {LOOKUP_SQL}"
    )))
    .bind("p1")
    .bind("d1")
    .bind("image-00-1x1-png")
    .bind(vec![0_u8; 20])
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_unique_probes(&custom.join("\n"));
    let execute = "EXECUTE lookup('p1', 'd1', 'image-00-1x1-png', '\\x00')";
    assert_unique_probes(&generic_plan(&mut conn, "lookup", LOOKUP_SQL, execute).await);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_plans_use_the_keyset_index_and_one_probe_per_claim(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = catalog(pool, &connect).await;
    let custom = |sql: &str| sqlx::AssertSqlSafe(format!("EXPLAIN (COSTS OFF) {sql}"));
    let candidates: Vec<String> = sqlx::query_scalar(custom(CANDIDATES_SQL))
        .bind(grace())
        .bind(None::<time::OffsetDateTime>)
        .bind(None::<String>)
        .bind(None::<Vec<u8>>)
        .bind(100_i64)
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_probes(&candidates.join("\n"), &["asset_claims_gc"]);
    let recheck: Vec<String> = sqlx::query_scalar(custom(RECHECK_SQL))
        .bind("p1")
        .bind(vec![0_u8; 32])
        .bind(grace())
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_probes(
        &recheck.join("\n"),
        &["asset_claims_pkey", "asset_blobs_pkey"],
    );

    let execute = "EXECUTE gc_candidates('1 day', now(), 'p1', '\\x00', 100)";
    let generic = generic_plan(&mut conn, "gc_candidates", CANDIDATES_SQL, execute).await;
    assert_probes(&generic, &["asset_claims_gc"]);
    let execute = "EXECUTE gc_recheck('p1', '\\x00', '1 day')";
    let generic = generic_plan(&mut conn, "gc_recheck", RECHECK_SQL, execute).await;
    assert_probes(&generic, &["asset_claims_pkey", "asset_blobs_pkey"]);
}

/// The document, the blob and the claim are each one unique-index probe;
/// no table but the tiny `datasets` one is ever scanned.
fn assert_unique_probes(plan: &str) {
    for index in [
        "projects_pkey",
        "documents_pkey",
        "asset_blobs_sha1_key",
        "asset_claims_pkey",
    ] {
        assert!(plan.contains(index), "no probe of {index}:\n{plan}");
    }
    for table in ["documents", "asset_blobs", "asset_claims"] {
        assert!(!plan.contains(&format!("Seq Scan on {table}")), "{plan}");
    }
    assert!(!plan.contains("documents_asset_sha1"), "{plan}");
}

/// `plan` reads the claims through `indexes` and checks each one's
/// liveness with one probe of `documents_asset_sha1` (an index condition on
/// the SHA-1 expression, never a hashed pass over all asset documents); no
/// sequential scan of a table that grows with the catalog.
fn assert_probes(plan: &str, indexes: &[&str]) {
    for index in indexes {
        assert!(plan.contains(index), "no scan of {index}:\n{plan}");
    }
    let probe = plan
        .split_once("Index Scan using documents_asset_sha1 on documents d")
        .and_then(|(_, rest)| rest.lines().nth(1))
        .unwrap_or_else(|| panic!("no probe of documents_asset_sha1:\n{plan}"));
    assert!(
        probe.contains("Index Cond: (split_part(id, '-'::text, 2) = "),
        "the probe does not use the SHA-1 expression:\n{plan}"
    );
    assert!(!plan.contains("Function Scan"), "{plan}");
    assert!(!plan.contains("hashed SubPlan"), "{plan}");
    for table in ["documents", "asset_blobs", "asset_claims"] {
        assert!(!plan.contains(&format!("Seq Scan on {table}")), "{plan}");
    }
}

/// Keep the physical partial index aligned with the runtime projection
/// in both directions. A narrower view could still use the same index.
/// Compare PostgreSQL's own rendering of both predicates in one session.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn asset_projection_matches_partial_index(pool: sqlx::PgPool) {
    let (view, predicate, key): (String, String, String) = sqlx::query_as(
        "SELECT pg_get_viewdef('public.asset_documents'::regclass),
                pg_get_expr(indpred, indrelid), pg_get_expr(indexprs, indrelid)
         FROM pg_catalog.pg_index
         WHERE indexrelid = 'public.documents_asset_sha1'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(view.ends_with(&format!("WHERE {predicate};")), "{view}");
    assert!(view.contains(&key), "{view}");
}

/// Neither comparison may run with a view or function owner's broader
/// privileges. The SQL body resolves dependencies at migration time.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn asset_liveness_uses_bound_invoker_objects(pool: sqlx::PgPool) {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_catalog.pg_class
         WHERE oid IN ('public.asset_documents'::regclass, 'public.asset_claim_liveness'::regclass)
           AND relkind = 'v' AND 'security_invoker=true' = ANY(reloptions)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 2);
    let guarded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_catalog.pg_proc
          WHERE oid IN (
              'liberty_sql.purge_claim_grace(text,timestamptz,interval)'::regprocedure,
              'liberty_sql.live_asset_references(text,bytea)'::regprocedure
          )
          AND NOT prosecdef AND prosqlbody IS NOT NULL AND provolatile = 's'
          AND NOT EXISTS (
              SELECT FROM pg_catalog.aclexplode(coalesce(proacl, pg_catalog.acldefault('f', proowner)))
              WHERE grantee = 0 AND privilege_type = 'EXECUTE'
          )",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(guarded, 2);
}

/// The grace and liveness probes must stay independent. A combined
/// correlated predicate can scan all project claims for a larger batch.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_claim_plans_probe_by_sha_and_keep_candidate_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = catalog(pool, &connect).await;
    sqlx::query("UPDATE datasets SET deleted_at = now() WHERE dataset_id = 1")
        .execute(&mut conn)
        .await
        .unwrap();
    let custom = |sql: &str| sqlx::AssertSqlSafe(format!("EXPLAIN (COSTS OFF) {sql}"));
    let candidates = |plan: &str| {
        assert_probes(
            plan,
            &[
                "documents_type_id",
                "asset_claims_pkey",
                "asset_blobs_sha1_key",
            ],
        );
        assert!(!plan.contains("Sort"), "{plan}");
    };
    let release = |plan: &str| assert_probes(plan, &["asset_claims_pkey", "asset_blobs_pkey"]);
    for limit in [1_i64, 200] {
        let plan: Vec<String> = sqlx::query_scalar(custom(PURGE_CANDIDATES))
            .bind(1_i32)
            .bind("p1")
            .bind(grace())
            .bind(limit)
            .fetch_all(&mut conn)
            .await
            .unwrap();
        candidates(&plan.join("\n"));
    }
    let plan: Vec<String> = sqlx::query_scalar(custom(PURGE_RELEASE))
        .bind(vec![0_u8; 32])
        .bind("p1")
        .bind(grace())
        .fetch_all(&mut conn)
        .await
        .unwrap();
    release(&plan.join("\n"));
    candidates(
        &generic_plan(
            &mut conn,
            "candidates",
            PURGE_CANDIDATES,
            "EXECUTE candidates(1, 'p1', '1 day', 200)",
        )
        .await,
    );
    release(
        &generic_plan(
            &mut conn,
            "release_claim",
            PURGE_RELEASE,
            "EXECUTE release_claim('\\x00', 'p1', '1 day')",
        )
        .await,
    );
}
