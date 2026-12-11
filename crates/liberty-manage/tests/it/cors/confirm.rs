//! `cors.delete` is destructive: on the `liberty` CLI and MCP it runs
//! only once confirmed with the origin's id, bound to that origin's
//! never-reused key; over HTTP the Sanity CLI asks the person itself.

use liberty_manage::{Confirm, ConfirmAnswer, Error, RowIdentity};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{add, applied, delete, lake};
use crate::fake::{mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn a_delete_runs_only_when_confirmed_for_that_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let made = applied(
        &service,
        &admin,
        add("p1", "https://studio.example", true),
        None,
    )
    .await
    .unwrap();
    let id = made.id.into_inner();

    let asked = applied(&service, &admin, delete("p1", id), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(
        question.place.to_string(),
        "p1",
        "the question names the project"
    );
    let wrong = Confirm::Typed((id + 1).to_string());
    refused(
        applied(&service, &admin, delete("p1", id), Some(&wrong)).await,
        |error| matches!(error, Error::ConfirmationRequired(_)),
    );
    let stale = Confirm::Answered(ConfirmAnswer {
        subject: id.to_string(),
        identity: RowIdentity::key(id + 1),
    });
    refused(
        applied(&service, &admin, delete("p1", id), Some(&stale)).await,
        |error| matches!(error, Error::ConfirmationStale { .. }),
    );
    assert_eq!(
        lake.log().await.origins,
        ["p1 https://studio.example"],
        "nothing deleted yet"
    );

    let answer = Confirm::Answered(question.answered());
    applied(&service, &admin, delete("p1", id), Some(&answer))
        .await
        .unwrap();
    assert_eq!(lake.log().await.origins, Vec::<String>::new());
    // Replayed after the delete, the answer finds nothing.
    let replayed = applied(&service, &admin, delete("p1", id), Some(&answer)).await;
    refused(replayed, |error| {
        matches!(error, Error::NotFound(liberty_manage::Missing::CorsOrigin))
    });
}
