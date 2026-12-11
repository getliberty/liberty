//! Integration tests for `dataset.mirror.promote` (H-3):
//! - Refuses promoting a `bootstrapping` mirror without `force: true`
//! - Allows promoting a `bootstrapping` mirror with `force: true`
//! - Binds destructive confirmation identity to `mirror_state.created_at` so a
//!   confirmation opened before `--rebaseline` is rejected as stale.

use liberty_core::DatasetScope;
use liberty_manage::datasets::MirrorPromote;
use liberty_manage::{Confirm, Conflict, Error, Mode, Outcome, ProjectRole};
use liberty_store::MirrorConfigRow;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, applied, mcp, project_member, robot};

fn cfg() -> MirrorConfigRow {
    MirrorConfigRow {
        source_url: "https://src.example.test".to_owned(),
        source_dataset: "src".to_owned(),
        api_version: "v2025-02-19".to_owned(),
    }
}

fn promote(force: bool) -> MirrorPromote {
    MirrorPromote {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
        force,
    }
}

#[sqlx::test(migrations = false)]
async fn h3_promote_guards_bootstrapping_and_rejects_stale_confirmation_after_rebaseline(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin_member = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_member)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    let ds = lake.store().dataset(&scope).await.unwrap();

    // 1. Start bootstrap (state = bootstrapping) -> promote without force refused.
    lake.store()
        .start_mirror_bootstrap(&ds, &cfg(), false)
        .await
        .unwrap();
    let err = applied(
        &service,
        &admin,
        promote(false),
        Some(&Confirm::Typed("production".to_owned())),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, Error::Conflict(Conflict::MirrorFailedRequiresForce)),
        "bootstrapping promote without force must fail: {err:?}"
    );

    // 2. Finish baseline (state = streaming) and open confirmation question for incarnation #1.
    lake.store().finish_mirror_baseline(&ds).await.unwrap();
    let Err(Error::ConfirmationRequired(q1)) =
        service.run(&admin, promote(false), Mode::Apply, None).await
    else {
        panic!("expected ConfirmationRequired");
    };

    // 3. Rebaseline creates incarnation #2 (resets mirror_state.created_at = now()).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    lake.store()
        .start_mirror_bootstrap(&ds, &cfg(), true)
        .await
        .unwrap();
    lake.store().finish_mirror_baseline(&ds).await.unwrap();

    // Old confirmation answer from incarnation #1 must be rejected as stale!
    let stale = service
        .run(
            &admin,
            promote(false),
            Mode::Apply,
            Some(&Confirm::Answered(q1.answered())),
        )
        .await;
    assert!(
        matches!(stale, Err(Error::ConfirmationStale { .. })),
        "confirmation from pre-rebaseline incarnation must be stale: {stale:?}"
    );

    // Fresh confirmation for incarnation #2 succeeds!
    let Err(Error::ConfirmationRequired(q2)) =
        service.run(&admin, promote(false), Mode::Apply, None).await
    else {
        panic!("expected fresh ConfirmationRequired");
    };
    assert_ne!(q1.identity, q2.identity);
    let ok = service
        .run(
            &admin,
            promote(false),
            Mode::Apply,
            Some(&Confirm::Answered(q2.answered())),
        )
        .await
        .unwrap();
    assert!(matches!(ok, Outcome::Applied(_)));

    // 4. Force-promoting a bootstrapping mirror succeeds when force: true is passed.
    lake.store()
        .start_mirror_bootstrap(&ds, &cfg(), true)
        .await
        .unwrap();
    let forced = applied(
        &service,
        &admin,
        promote(true),
        Some(&Confirm::Typed("production".to_owned())),
    )
    .await
    .unwrap();
    assert_eq!(forced.dataset.as_str(), "production");
}

#[sqlx::test(migrations = false)]
async fn m1_force_promote_bootstrapping_sequences_baseline_and_advances_webhook_cursor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
    let admin_member = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_member)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    let ds = lake.store().dataset(&scope).await.unwrap();

    sqlx::query(
        "INSERT INTO public.webhooks (webhook_id, project_id, dataset_name, name, url, http_method, api_version, rule, created_by)
         VALUES ('wh-boot-promote', 'p1', '*', 'boot-hook', 'https://example.test/hook', 'POST', 'v2025-02-19', '{\"on\":[\"create\"]}', 'admin')",
    )
    .execute(&raw)
    .await
    .unwrap();

    lake.store()
        .start_mirror_bootstrap(&ds, &cfg(), false)
        .await
        .unwrap();
    let body = liberty_store::DocumentBody::from_json(
        r#"{"_id":"boot-doc-1","_type":"post","_rev":"r-boot-1","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z","title":"hi"}"#.to_owned(),
    )
    .unwrap();
    lake.store()
        .write_mirror_baseline_batch(
            &ds,
            vec![liberty_store::MirrorBaselineDoc {
                id: "boot-doc-1".parse().unwrap(),
                doc_type: "post".to_owned(),
                rev: "r-boot-1".parse().unwrap(),
                created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                body,
            }],
        )
        .await
        .unwrap();

    // Force-promote directly from `bootstrapping` WITHOUT calling finalize/finish baseline.
    let promoted = applied(
        &service,
        &admin,
        promote(true),
        Some(&Confirm::Typed("production".to_owned())),
    )
    .await
    .unwrap();
    assert_eq!(promoted.dataset.as_str(), "production");

    let seq_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.txn_seq WHERE dataset_id = $1 AND txn_id = 'r-boot-1'",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(seq_count, 1, "baseline txn must be sequenced in txn_seq");

    let docs_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.txn_docs WHERE dataset_id = $1 AND txn_id = 'r-boot-1' AND doc_id = 'boot-doc-1'",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(docs_count, 1, "baseline doc must be indexed in txn_docs");

    let cursor_seq: i64 =
        sqlx::query_scalar("SELECT seq FROM public.webhook_cursors WHERE dataset_id = $1")
            .bind(ds.id)
            .fetch_one(&raw)
            .await
            .unwrap();
    assert!(
        cursor_seq > 0,
        "webhook_cursors.seq must advance to head seq > 0, got {cursor_seq}"
    );
}
