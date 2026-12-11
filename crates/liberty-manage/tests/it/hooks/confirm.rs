//! `hook.delete` is destructive: on the `liberty` CLI and MCP it runs
//! only once confirmed with the hook's id, bound to that hook's creation
//! instant; over HTTP the Sanity CLI asks the person itself.

use liberty_manage::{Confirm, ConfirmAnswer, Error, Missing, RowIdentity};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, lake, service, stored};
use crate::fake::{mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn a_hook_delete_runs_only_when_confirmed_for_that_hook(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = mcp(&robot("admin"));
    let made = applied(&service, &admin, create("p1", json!({})), None)
        .await
        .unwrap();
    let id = made.hook.id.to_string();

    let asked = applied(&service, &admin, delete("p1", &id), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(
        question.place.to_string(),
        "p1",
        "the question names the project"
    );
    let wrong = Confirm::Typed(format!("{id}x"));
    refused(
        applied(&service, &admin, delete("p1", &id), Some(&wrong)).await,
        |e| matches!(e, Error::ConfirmationRequired(_)),
    );
    let stale = Confirm::Answered(ConfirmAnswer {
        subject: id.clone(),
        identity: RowIdentity::created_at(1),
    });
    refused(
        applied(&service, &admin, delete("p1", &id), Some(&stale)).await,
        |e| matches!(e, Error::ConfirmationStale { .. }),
    );
    assert_eq!(
        stored(&lake, "x").await.0,
        ["p1 Deploy true"],
        "nothing deleted yet"
    );

    let answer = Confirm::Answered(question.answered());
    applied(&service, &admin, delete("p1", &id), Some(&answer))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "x").await.0, ["p1 Deploy false"]);
    let replayed = applied(&service, &admin, delete("p1", &id), Some(&answer)).await;
    refused(replayed, |e| matches!(e, Error::NotFound(Missing::Webhook)));
}
