//! Scheduled-release referenced-document delete guard and GIN index tests.

use liberty_core::Timestamp;
use liberty_mutate::ReleaseAction;
use liberty_store::{CommitError, InvalidWrite};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::Duration;

use super::super::fixture::ReleaseLake;

fn future_timestamp() -> Timestamp {
    Timestamp::try_from(time::OffsetDateTime::now_utc() + Duration::hours(1)).unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn scheduled_release_referenced_documents_cannot_be_deleted(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release(
        "t-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-seed",
        r#"[
            {"create":{"_id":"post-1","_type":"post","title":"pub"}},
            {"create":{"_id":"author-1","_type":"author","name":"Ada"}},
            {"create":{"_id":"tag-weak","_type":"tag","label":"weak"}},
            {"create":{"_id":"unrelated","_type":"post","title":"free"}},
            {"create":{
                "_id":"versions.r1.post-1",
                "_type":"post",
                "title":"rel",
                "author":{"_type":"reference","_ref":"author-1"},
                "weakTag":{"_type":"reference","_ref":"tag-weak","_weak":true}
            }}
        ]"#,
    )
    .await
    .unwrap();
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: future_timestamp(),
        }],
    )
    .await
    .unwrap();

    // Deleting the published counterpart of a version in the scheduled release is rejected.
    let err = lake
        .mutate("t-del-post", r#"[{"delete":{"id":"post-1"}}]"#)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { ref id, ref release })
                if id.to_string() == "post-1" && release.as_str() == "r1"
        ),
        "expected ScheduledReleaseReferenced for post-1, got {err:?}"
    );

    // Deleting a document strongly referenced by a version in the scheduled release is rejected.
    let err = lake
        .mutate("t-del-author", r#"[{"delete":{"id":"author-1"}}]"#)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { ref id, ref release })
                if id.to_string() == "author-1" && release.as_str() == "r1"
        ),
        "expected ScheduledReleaseReferenced for author-1, got {err:?}"
    );

    // Weakly referenced and unrelated documents can still be deleted.
    lake.mutate("t-del-weak", r#"[{"delete":{"id":"tag-weak"}}]"#)
        .await
        .unwrap();
    lake.mutate("t-del-unrelated", r#"[{"delete":{"id":"unrelated"}}]"#)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn strong_ref_lock_uses_gin_index_and_handles_edge_cases(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release(
        "t-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();

    let mut mutations = vec![
        serde_json::json!({"create":{"_id":"target-delete-ok","_type":"author"}}),
        serde_json::json!({"create":{"_id":"target-nonbool-sys","_type":"author"}}),
        serde_json::json!({"create":{"_id":"target-arr-weak","_type":"author"}}),
        serde_json::json!({"create":{"_id":"target-unreferenced","_type":"author"}}),
        serde_json::json!({"create":{
            "_id":"versions.r1.v-del",
            "_type":"post",
            "_system":{"delete":true},
            "author":{"_ref":"target-delete-ok"}
        }}),
        serde_json::json!({"create":{
            "_id":"versions.r1.v-nonbool",
            "_type":"post",
            "_system":{"delete":"not-a-bool"},
            "author":{"_ref":"target-nonbool-sys"}
        }}),
        serde_json::json!({"create":{
            "_id":"versions.r1.v-arrweak",
            "_type":"post",
            "author":{"_ref":"target-arr-weak","_weak":[true]}
        }}),
    ];
    for i in 0..200 {
        mutations.push(serde_json::json!({"create":{
            "_id": format!("versions.r1.extra-{i}"),
            "_type": "post",
            "author": {"_ref": format!("other-{i}")}
        }}));
    }
    lake.mutate("t-seed", &serde_json::Value::Array(mutations).to_string())
        .await
        .unwrap();
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: future_timestamp(),
        }],
    )
    .await
    .unwrap();

    // Version with `_system.delete: true` does NOT block deleting `target-delete-ok`.
    lake.mutate("t-del-ok", r#"[{"delete":{"id":"target-delete-ok"}}]"#)
        .await
        .unwrap();

    // Version with `_system.delete: "not-a-bool"` is still live (no cast error) and blocks delete.
    let err = lake
        .mutate(
            "t-del-nonbool",
            r#"[{"delete":{"id":"target-nonbool-sys"}}]"#,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { ref id, .. })
            if id.to_string() == "target-nonbool-sys"
    ));

    // Version with `_weak: [true]` is not boolean true, so it still blocks delete.
    let err = lake
        .mutate("t-del-arrweak", r#"[{"delete":{"id":"target-arr-weak"}}]"#)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { ref id, .. })
            if id.to_string() == "target-arr-weak"
    ));

    // Verify PG18 plans the strong-ref lookup through `documents_version_strong_refs`.
    sqlx::query("ANALYZE public.documents")
        .execute(&lake.db)
        .await
        .unwrap();
    let key = format!("{}:target-unreferenced", lake.ds.id);
    let plan: Vec<String> = sqlx::query_scalar(
        r#"EXPLAIN (ANALYZE, BUFFERS)
           SELECT d.variant, d.body
             FROM public.documents d
            WHERE d.dataset_id = $1
              AND d.variant <> ''
              AND d.variant <> 'drafts'
              AND position('"_ref"' in d.body) > 0
              AND (d.idx -> '_system' -> 'delete') IS DISTINCT FROM 'true'::jsonb
              AND liberty_sql.version_strong_refs(d.dataset_id, d.body) && $2::text[]
              AND d.variant = ANY($3::text[])
            ORDER BY d.variant, d.id
            LIMIT 1"#,
    )
    .bind(lake.ds.id)
    .bind(&[key][..])
    .bind(&["r1"][..])
    .fetch_all(&lake.db)
    .await
    .unwrap();
    let plan_text = plan.join("\n");
    assert!(
        plan_text.contains("documents_version_strong_refs"),
        "expected GIN index scan on documents_version_strong_refs, got:\n{plan_text}"
    );
    assert!(
        !plan_text.contains("Heap Blocks:"),
        "unreferenced doc should touch 0 heap blocks, got:\n{plan_text}"
    );
}
