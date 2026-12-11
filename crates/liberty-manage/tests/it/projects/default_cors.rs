//! `project.create` with `create_default_cors_origin` (Sanity's
//! `createDefaultCorsOrigin`, default `true`): Studio's development origin,
//! `http://localhost:3333` with credentials, is stored in the create's
//! transaction through `cors.add`'s statement, so the project's CORS
//! generation moves with it and a failed insert rolls the project back.

use liberty_manage::{Error, Mode, Outcome};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{alice, applied, create, lake, projects};
use crate::fake::{Lake, http, operator, refused};

/// The stored origins of `project` and its CORS generation.
async fn cors(lake: &Lake, project: &str) -> (Vec<(String, bool)>, i64) {
    let origins = sqlx::query_as(
        "SELECT origin, allow_credentials FROM cors_origins WHERE project_id = $1 ORDER BY 1",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap();
    let generation =
        sqlx::query_scalar("SELECT cors_generation FROM projects WHERE project_id = $1")
            .bind(project)
            .fetch_one(lake.pool())
            .await
            .unwrap();
    (origins, generation)
}

#[sqlx::test(migrations = false)]
async fn a_new_project_allows_studios_development_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let untouched = cors(&lake, "p1").await.1;
    for ctx in [http(&alice()), operator()] {
        let made = applied(&service, &ctx, create("acme", "Studio"))
            .await
            .unwrap();
        let (origins, generation) = cors(&lake, made.project.id.as_str()).await;
        assert_eq!(origins, [("http://localhost:3333".to_owned(), true)]);
        assert!(
            generation > untouched,
            "the CORS generation moved: {generation}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn the_origin_is_the_default_and_can_be_declined(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ctx = http(&alice());
    let input = json!({"organization": "acme", "display_name": "Defaulted"});
    let Outcome::Applied(made) = service
        .run_named(&ctx, "project.create", input, Mode::Apply, None)
        .await
        .unwrap()
    else {
        panic!("applied");
    };
    let id = made["id"].as_str().unwrap();
    assert_eq!(cors(&lake, id).await.0.len(), 1, "{made}");

    let mut declined = create("acme", "Declined");
    declined.create_default_cors_origin = false;
    let made = applied(&service, &ctx, declined).await.unwrap();
    assert_eq!(cors(&lake, made.project.id.as_str()).await.0, []);
    let log = lake.log().await;
    let change = log.committed.last().unwrap().change.as_deref().unwrap();
    assert!(!change.contains("corsOrigin"), "{change}");
}

#[sqlx::test(migrations = false)]
async fn a_failed_origin_rolls_the_project_back(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    lake.fail_on("INSERT", "cors_origins").await;
    let failed = applied(&lake.service(), &http(&alice()), create("acme", "Doomed")).await;
    refused(failed, |error| matches!(error, Error::Store(_)));
    assert_eq!(projects(&lake).await, ["p1", "p2", "r1"]);
    assert!(
        lake.log().await.committed.is_empty(),
        "a rolled-back create audits nothing"
    );
}
