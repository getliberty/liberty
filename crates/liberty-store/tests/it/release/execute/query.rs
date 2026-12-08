//! `sanity::partOfRelease` perspective query tests.

use std::sync::Arc;

use liberty_core::{EvaluationMemory, Perspective};
use liberty_groq::{DateTime, EvalContext, evaluate, parse};
use liberty_mutate::ReleaseAction;
use liberty_store::{PushdownMode, ReadAccess, Store, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn part_of_release_finds_versions_only_under_raw_perspective(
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
            {"create":{"_id":"d1","_type":"post","title":"pub"}},
            {"create":{"_id":"versions.r1.d1","_type":"post","title":"rel1"}},
            {"create":{"_id":"versions.r1.d2","_type":"post","title":"rel2"}},
            {"create":{"_id":"versions.r2.d3","_type":"post","title":"other-rel"}}
        ]"#,
    )
    .await
    .unwrap();

    let query = Arc::new(parse(r#"*[sanity::partOfRelease("r1")] | order(_id asc)._id"#).unwrap());
    let now = DateTime::from_millis(1_700_000_000_000).unwrap();

    for pushdown in [PushdownMode::On, PushdownMode::Off] {
        let store = Store::from_pool(
            PgPoolOptions::new()
                .max_connections(4)
                .connect_lazy_with(connect.clone()),
            StoreOptions {
                pushdown,
                ..fixture::OPTIONS
            },
        )
        .unwrap();

        let raw_source = store
            .open_source(
                &lake.ds.scope,
                &Perspective::Raw,
                EvaluationMemory::DEFAULT,
                |_| ReadAccess::All,
            )
            .await
            .unwrap();
        let raw_result = tokio::task::spawn_blocking({
            let query = Arc::clone(&query);
            move || {
                let cx = EvalContext::new(now);
                evaluate(&query, &raw_source, &cx)
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            raw_result.to_json().to_string(),
            r#"["versions.r1.d1","versions.r1.d2"]"#,
            "pushdown={pushdown:?} under raw perspective"
        );

        let pub_source = store
            .open_source(
                &lake.ds.scope,
                &Perspective::Published,
                EvaluationMemory::DEFAULT,
                |_| ReadAccess::All,
            )
            .await
            .unwrap();
        let pub_result = tokio::task::spawn_blocking({
            let query = Arc::clone(&query);
            move || {
                let cx = EvalContext::new(now);
                evaluate(&query, &pub_source, &cx)
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            pub_result.to_json().to_string(),
            "[]",
            "pushdown={pushdown:?} under published perspective must find nothing"
        );
    }
}
