//! A `dataset.delete` confirmation is bound to the live row's creation
//! instant, so a delete and re-create between question and answer is stale;
//! and every dataset write rolls back with its audit row.

use liberty_manage::datasets::Visibility;
use liberty_manage::{Confirm, Error};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, create, delete, edit, lake, stored};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn a_delete_answer_goes_stale_when_the_name_is_made_again(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    applied(
        &service,
        &admin,
        create("p1", "staging", Visibility::Private),
        None,
    )
    .await
    .unwrap();
    let asked = applied(&service, &admin, delete("p1", "staging"), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(
        question.subject.to_string(),
        "staging",
        "the person types the name"
    );

    // Another caller deletes the dataset and makes one under the same name.
    let other = http(&robot("admin"));
    applied(&service, &other, delete("p1", "staging"), None)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    applied(
        &service,
        &other,
        create("p1", "staging", Visibility::Public),
        None,
    )
    .await
    .unwrap();

    let answer = Confirm::Answered(question.answered());
    let late = applied(&service, &admin, delete("p1", "staging"), Some(&answer)).await;
    refused(late, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    assert_eq!(
        stored(&lake, "p1").await,
        ["production public", "staging public"],
        "the answer about the first dataset leaves the second"
    );
}

#[sqlx::test(migrations = false)]
async fn dataset_writes_roll_back_when_their_audit_row_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    // The change is written first; the audit row is the last statement.
    lake.fail_on("INSERT", "audit_events").await;
    let made = applied(
        &service,
        &admin,
        create("p1", "staging", Visibility::Private),
        None,
    )
    .await;
    refused(made, |error| matches!(error, Error::Store(_)));
    let changed = applied(
        &service,
        &admin,
        edit("p1", "production", Visibility::Private),
        None,
    )
    .await;
    refused(changed, |error| matches!(error, Error::Store(_)));
    let gone = applied(&service, &admin, delete("p1", "production"), None).await;
    refused(gone, |error| matches!(error, Error::Store(_)));
    assert_eq!(
        stored(&lake, "p1").await,
        ["production public"],
        "each change rolled back with its audit row"
    );
    assert_eq!(lake.log().await.committed.len(), 0, "nor any audit row");
}
