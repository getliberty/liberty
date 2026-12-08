//! PostgreSQL 18 `EXPLAIN (ANALYZE, BUFFERS)` index-usage checks for
//! `view.sql` (`documents_pkey`) and `claim_due.sql` (`release_schedules_due`;
//! M5 Task R2).

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn release_view_and_claim_due_use_expected_indexes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    sqlx::query(
        r#"INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
           SELECT $1,
                  'versions.r1.d' || g,
                  'post',
                  'rev-' || g,
                  now(),
                  now(),
                  format('{"_id":"versions.r1.d%s","_type":"post","_rev":"rev-%s","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}', g, g),
                  '{"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}'::jsonb
             FROM generate_series(1, 200) AS g"#,
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
           SELECT $1,
                  'other-' || g,
                  'post',
                  'rev-' || g,
                  now(),
                  now(),
                  format('{"_id":"other-%s","_type":"post","_rev":"rev-%s","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}', g, g),
                  '{"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}'::jsonb
             FROM generate_series(1, 1000) AS g"#,
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query(
        r"INSERT INTO public.release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev)
           SELECT $1, 'r' || g, now() + ((g - 5) || ' minutes')::interval, 'u1', 'rev-' || g
             FROM generate_series(1, 300) AS g",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query("ANALYZE public.documents, public.release_schedules")
        .execute(&lake.db)
        .await
        .unwrap();

    let view_plan: Vec<String> = sqlx::query_scalar(
        r"EXPLAIN (ANALYZE, BUFFERS)
           SELECT d.id, d.rev, d.updated_at, d.body, d.base_id
             FROM unnest($2::text[], $3::text[]) AS r(lo, hi)
             JOIN public.documents d
               ON d.dataset_id = $1 AND d.id >= r.lo AND d.id < r.hi
            ORDER BY d.id
            LIMIT 10001",
    )
    .bind(lake.ds.id)
    .bind(&["versions.r1."][..])
    .bind(&["versions.r1/"][..])
    .fetch_all(&lake.db)
    .await
    .unwrap();
    let view_text = view_plan.join("\n");
    assert!(
        view_text.contains("documents_pkey"),
        "expected documents_pkey range scan in view.sql, got:\n{view_text}"
    );

    let claim_plan: Vec<String> = sqlx::query_scalar(
        r"EXPLAIN (ANALYZE, BUFFERS)
           SELECT rs.dataset_id, rs.release_id
             FROM public.release_schedules rs
             JOIN public.live_datasets d ON d.dataset_id = rs.dataset_id
            WHERE rs.publish_at <= now()
              AND (rs.claimed_until IS NULL OR rs.claimed_until <= now())
              AND rs.attempts < 5
            ORDER BY rs.publish_at, rs.dataset_id, rs.release_id
            LIMIT 32
            FOR UPDATE OF rs SKIP LOCKED",
    )
    .fetch_all(&lake.db)
    .await
    .unwrap();
    let claim_text = claim_plan.join("\n");
    assert!(
        claim_text.contains("release_schedules_due"),
        "expected release_schedules_due index scan in claim_due.sql, got:\n{claim_text}"
    );
}
