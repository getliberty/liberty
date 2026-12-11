//! What `dataset.delete` removes with the dataset, and what a refused
//! change leaves behind.

use liberty_manage::datasets::Visibility;
use liberty_manage::{Conflict, Error};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, create, delete, lake, stored};
use crate::fake::{Lake, http, refused, robot};

/// The GraphQL APIs and webhooks of `project`, as `<kind> <dataset>`.
async fn scoped(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT 'graphql ' || dataset_name FROM graphql_apis WHERE project_id = $1
         UNION ALL
         SELECT 'hook ' || dataset_name FROM webhooks WHERE project_id = $1
         ORDER BY 1",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

async fn seed_scoped(lake: &Lake, project: &str) {
    sqlx::query(
        "INSERT INTO graphql_apis (project_id, dataset_name, tag, generation, playground_enabled, spec)
         VALUES ($1, 'production', 'default', 'gen3', false, '{}')",
    )
    .bind(project)
    .execute(lake.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by)
         SELECT $1 || '-' || d, $1, d, d, 'https://example.test/hook', 'POST', 'v2025-01-01',
                '{\"on\": [\"create\"]}', 'seed'
         FROM unnest(ARRAY['production', '*']) AS d",
    )
    .bind(project)
    .execute(lake.pool())
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
async fn delete_drops_the_dataset_scoped_resources_and_frees_the_name(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    seed_scoped(&lake, "p1").await;
    seed_scoped(&lake, "p2").await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    applied(&service, &admin, delete("p1", "production"), None)
        .await
        .unwrap();
    assert_eq!(stored(&lake, "p1").await, Vec::<String>::new());
    assert_eq!(
        scoped(&lake, "p1").await,
        ["hook *"],
        "a hook on every dataset outlives one of them"
    );
    let untouched = ["graphql production", "hook *", "hook production"];
    assert_eq!(scoped(&lake, "p2").await, untouched);

    let again = applied(
        &service,
        &admin,
        create("p1", "production", Visibility::Private),
        None,
    )
    .await;
    assert_eq!(again.unwrap().acl_mode.to_string(), "private");
    assert_eq!(scoped(&lake, "p1").await, ["hook *"], "nothing inherited");
}

#[sqlx::test(migrations = false)]
async fn a_taken_name_is_a_conflict_and_leaves_no_trace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let taken = applied(
        &service,
        &admin,
        create("p1", "production", Visibility::Private),
        None,
    )
    .await;
    refused(taken, |error| {
        matches!(error, Error::Conflict(Conflict::DatasetExists))
    });
    assert_eq!(Error::Conflict(Conflict::DatasetExists).http_status(), 409);
    assert_eq!(stored(&lake, "p1").await, ["production public"]);
    let log = lake.log().await;
    assert!(log.committed.is_empty(), "rolled back: {:?}", log.committed);
}
