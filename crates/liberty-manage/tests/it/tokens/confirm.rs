//! `token.delete` is destructive: on the `liberty` CLI and MCP it runs
//! only once confirmed with the token's id, bound to when that robot was
//! created; over HTTP the Sanity CLI asks the person itself.

use liberty_manage::{Confirm, ConfirmAnswer, Error, Missing, RowIdentity};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, delete, lake, seeded, stored};
use crate::fake::{mcp, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn a_delete_runs_only_when_confirmed_for_that_token(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let created = seeded(&lake, "bot", "p1", "viewer", 1).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));

    let asked = applied(&service, &admin, delete("p1", "bot"), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(
        question.place.to_string(),
        "p1",
        "the question names the project"
    );
    let wrong = Confirm::Typed("other".to_owned());
    refused(
        applied(&service, &admin, delete("p1", "bot"), Some(&wrong)).await,
        |error| matches!(error, Error::ConfirmationRequired(_)),
    );
    let stale = Confirm::Answered(ConfirmAnswer {
        subject: "bot".to_owned(),
        identity: RowIdentity::created_at(created + 1),
    });
    refused(
        applied(&service, &admin, delete("p1", "bot"), Some(&stale)).await,
        |error| matches!(error, Error::ConfirmationStale { .. }),
    );
    assert_eq!(
        stored(&lake).await,
        ["p1 seeded viewer"],
        "nothing deleted yet"
    );

    let answer = Confirm::Answered(question.answered());
    // A robot deleted and made again under the same id is another row: the
    // answer about the first does not delete the second.
    sqlx::query("DELETE FROM robots WHERE robot_id = 'bot'")
        .execute(lake.pool())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    seeded(&lake, "bot", "p1", "editor", 2).await;
    refused(
        applied(&service, &admin, delete("p1", "bot"), Some(&answer)).await,
        |error| matches!(error, Error::ConfirmationStale { .. }),
    );
    let typed = Confirm::Typed("bot".to_owned());
    applied(&service, &operator(), delete("p1", "bot"), Some(&typed))
        .await
        .unwrap();
    assert_eq!(stored(&lake).await, Vec::<String>::new());
    let replayed = applied(&service, &admin, delete("p1", "bot"), Some(&typed)).await;
    refused(replayed, |error| {
        matches!(error, Error::NotFound(Missing::Robot))
    });
}
