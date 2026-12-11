//! Who may manage GraphQL APIs: administrators and Developer users of the
//! project (decision `2026-12-16-developer-infrastructure-grants`); not
//! viewers, editors, nor Developer robots (capped at Editor). Every member
//! lists them. Another tenant's project and a missing one answer alike.

use liberty_manage::{Error, Missing, Principal, ProjectRole, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, blog, deploy, gen2, list, stored, undeploy, validate};
use crate::fake::{Lake, http, project_member, refused, robot};

fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    use ProjectRole::{Administrator, Developer, Editor, Viewer};
    let members = [
        (robot("admin"), project_member("p1", &[Administrator])),
        (robot("viewer"), project_member("p1", &[Viewer])),
        (robot("editor"), project_member("p1", &[Editor])),
        (robot("dev-robot"), project_member("p1", &[Developer])),
        (user("dev-user"), project_member("p1", &[Developer])),
    ];
    Lake::with_principals(pool, connect, &members).await
}

#[sqlx::test(migrations = false)]
async fn only_graphql_managers_validate_deploy_and_undeploy(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let forbidden = |error: &Error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    for denied in [robot("viewer"), robot("editor"), robot("dev-robot")] {
        let ctx = http(&denied);
        let checked = applied(&service, &ctx, validate("p1", "production", &blog()), None);
        refused(checked.await, forbidden);
        let made = applied(&service, &ctx, deploy("p1", "production", &blog()), None);
        refused(made.await, forbidden);
        let gone = applied(&service, &ctx, undeploy("p1", "production"), None);
        refused(gone.await, forbidden);
        let listed = applied(&service, &ctx, list("p1"), None).await;
        assert_eq!(listed.unwrap(), [], "every member lists the APIs");
    }
    assert_eq!(stored(&lake, "p1").await, Vec::<String>::new());
    assert_eq!(lake.log().await.denied.len(), 9, "each refusal is audited");

    for allowed in [user("dev-user"), robot("admin")] {
        let ctx = http(&allowed);
        applied(&service, &ctx, validate("p1", "production", &blog()), None)
            .await
            .unwrap();
        applied(&service, &ctx, deploy("p1", "production", &blog()), None)
            .await
            .unwrap();
        applied(&service, &ctx, undeploy("p1", "production"), None)
            .await
            .unwrap();
    }
    assert_eq!(lake.log().await.committed.len(), 4);
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_targets_are_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    // A GraphQL API names its dataset: outside the caller's scope, or
    // absent, the dataset is what is not found, whatever its project, and
    // before an invalid specification is.
    let no_dataset = |error: &Error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Dataset))
        )
    };
    for (project, dataset) in [("r1", "production"), ("p2", "production"), ("nosuch", "x")] {
        let gone = applied(&service, &admin, undeploy(project, dataset), None);
        refused(gone.await, no_dataset);
    }
    let unknown = [
        ("r1", "production"),
        ("p2", "production"),
        ("nosuch", "x"),
        ("p1", "nosuch"),
    ];
    for (project, dataset) in unknown {
        let checked = applied(&service, &admin, validate(project, dataset, &gen2()), None);
        refused(checked.await, no_dataset);
        let made = applied(&service, &admin, deploy(project, dataset, &blog()), None);
        refused(made.await, no_dataset);
    }
    for project in ["r1", "p2", "nosuch"] {
        let listed = applied(&service, &admin, list(project), None).await;
        refused(listed, |error| {
            matches!(
                error,
                Error::NotFound(Missing::Target(TargetLevel::Project))
            )
        });
    }
    // In its own project's datasets, what an undeploy misses is the API.
    for dataset in ["production", "nosuch"] {
        let nothing = applied(&service, &admin, undeploy("p1", dataset), None).await;
        refused(nothing, |error| {
            matches!(error, Error::NotFound(Missing::GraphqlApi))
        });
    }
    assert_eq!(stored(&lake, "p2").await, Vec::<String>::new());
    assert_eq!(stored(&lake, "r1").await, Vec::<String>::new());
}
