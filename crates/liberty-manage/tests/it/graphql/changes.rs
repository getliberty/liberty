//! What a failed deploy or undeploy leaves (nothing: the change and its
//! audit row share one transaction), and an undeploy confirmed before the
//! API was deployed again.

use liberty_manage::{Confirm, Error};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, blog, deploy, lake, stored, undeploy, without_title};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn a_failed_audit_rolls_the_deploy_and_undeploy_back(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    applied(&service, &admin, deploy("p1", "production", &blog()), None)
        .await
        .unwrap();
    let deployed = sqlx::query_scalar::<_, String>("SELECT spec::text FROM graphql_apis")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    lake.fail_on("INSERT", "audit_events").await;

    let redeploy = applied(
        &service,
        &admin,
        deploy("p1", "production", &without_title()),
        None,
    );
    refused(redeploy.await, |error| matches!(error, Error::Store(_)));
    let after = sqlx::query_scalar::<_, String>("SELECT spec::text FROM graphql_apis")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    assert_eq!(after, deployed, "the redeploy rolled back");

    let gone = applied(&service, &admin, undeploy("p1", "production"), None).await;
    refused(gone, |error| matches!(error, Error::Store(_)));
    assert_eq!(stored(&lake, "p1").await, ["production default true"]);
}

#[sqlx::test(migrations = false)]
async fn an_undeploy_confirmed_before_a_redeploy_is_stale(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    applied(&service, &admin, deploy("p1", "production", &blog()), None)
        .await
        .unwrap();
    let asked = applied(&service, &admin, undeploy("p1", "production"), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(
        question.place.to_string(),
        "p1/production",
        "the question names the dataset"
    );
    let typed = Confirm::Typed("other".to_owned());
    refused(
        applied(&service, &admin, undeploy("p1", "production"), Some(&typed)).await,
        |error| matches!(error, Error::ConfirmationRequired(_)),
    );

    // Undeployed and deployed again between the question and its answer.
    let direct = http(&robot("admin"));
    applied(&service, &direct, undeploy("p1", "production"), None)
        .await
        .unwrap();
    applied(&service, &direct, deploy("p1", "production", &blog()), None)
        .await
        .unwrap();
    let answer = Confirm::Answered(question.answered());
    let stale = applied(
        &service,
        &admin,
        undeploy("p1", "production"),
        Some(&answer),
    )
    .await;
    refused(stale, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    assert_eq!(stored(&lake, "p1").await, ["production default true"]);

    let typed = Confirm::Typed("default".to_owned());
    applied(&service, &admin, undeploy("p1", "production"), Some(&typed))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "p1").await, Vec::<String>::new());
}
