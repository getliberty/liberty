//! `member.remove`: a confirmed removal, bound to the membership row.

use liberty_manage::{Confirm, Error, Missing, Mode, Outcome, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, applied, change_of, join, lake, last_administrator, remove, stored, user};
use crate::fake::{http, mcp, refused, robot};

/// Asks to remove `user` as `ctx`: the question's answer.
async fn asked(
    service: &liberty_manage::Service,
    ctx: &liberty_manage::CallContext,
    user: &str,
) -> Confirm {
    match service.run(ctx, remove(user), Mode::Apply, None).await {
        Err(Error::ConfirmationRequired(question)) => {
            assert_eq!(question.subject.to_string(), user);
            assert_eq!(question.place.to_string(), "p1");
            Confirm::Answered(question.answered())
        }
        other => panic!("asked: {other:?}"),
    }
}

#[sqlx::test(migrations = false)]
async fn member_remove_asks_then_removes_and_audits_ids_and_role_names_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let answer = asked(&service, &admin, "bob").await;
    assert_eq!(stored(&lake, "p1").await, SEEDED, "asking removes nothing");
    applied(&service, &admin, remove("bob"), Some(&answer))
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann administrator", "cat viewer"]
    );
    let change: serde_json::Value =
        serde_json::from_str(&change_of(&lake, "member.remove").await).unwrap();
    assert_eq!(
        change,
        serde_json::json!({"before": {"user": "bob", "role": "editor"}})
    );
    let replay = applied(&service, &admin, remove("bob"), Some(&answer)).await;
    refused(replay, |error| {
        matches!(error, Error::NotFound(Missing::Member))
    });
}

#[sqlx::test(migrations = false)]
async fn member_remove_refuses_a_stale_confirmation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let answer = asked(&service, &admin, "bob").await;
    // Bob is removed and added again: the same id, another membership.
    sqlx::query("DELETE FROM memberships WHERE project_id = 'p1' AND user_id = 'bob'")
        .execute(lake.pool())
        .await
        .unwrap();
    join(&lake, "p1", "bob", "editor").await;
    let stale = applied(&service, &admin, remove("bob"), Some(&answer)).await;
    refused(stale, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    assert_eq!(stored(&lake, "p1").await, SEEDED);

    let planned = service.run(&admin, remove("bob"), Mode::DryRun, None).await;
    assert!(matches!(planned, Ok(Outcome::WouldApply(_))), "{planned:?}");
    assert_eq!(stored(&lake, "p1").await, SEEDED, "a plan removes nothing");

    let current = asked(&service, &admin, "bob").await;
    applied(&service, &admin, remove("bob"), Some(&current))
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann administrator", "cat viewer"]
    );
}

#[sqlx::test(migrations = false)]
async fn member_remove_by_a_viewer_in_a_foreign_project_or_of_a_stranger_changes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    join(&lake, "r1", "bob", "editor").await;
    let service = lake.service();
    let typed = Confirm::Typed("bob".to_owned());
    let viewer = http(&robot("viewer"));
    let denied = applied(&service, &viewer, remove("bob"), Some(&typed)).await;
    refused(denied, |error| matches!(error, Error::Forbidden { .. }));
    let admin = http(&robot("admin"));
    let mut foreign = remove("bob");
    foreign.project = "r1".parse().unwrap();
    let hidden = applied(&service, &admin, foreign, Some(&typed)).await;
    refused(hidden, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    for stranger in ["nobody", "r-bot"] {
        let confirm = Confirm::Typed(stranger.to_owned());
        let missing = applied(&service, &admin, remove(stranger), Some(&confirm)).await;
        refused(missing, |error| {
            matches!(error, Error::NotFound(Missing::Member))
        });
    }
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    assert_eq!(stored(&lake, "r1").await, ["bob editor"]);
    let log = lake.log().await;
    assert!(log.committed.is_empty(), "{log:?}");
}

#[sqlx::test(migrations = false)]
async fn member_remove_keeps_the_last_administrator_and_the_ceiling(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = mcp(&user("ann"));
    let alone = Confirm::Typed("ann".to_owned());
    let refused_alone = applied(&service, &ann, remove("ann"), Some(&alone)).await;
    refused(refused_alone, last_administrator);
    assert_eq!(stored(&lake, "p1").await, SEEDED);

    // A caller below the administrator cannot remove one, even when another
    // administrator would stay.
    applied(
        &service,
        &ann,
        super::set_role("bob", "administrator"),
        None,
    )
    .await
    .unwrap();
    let mixed = http(&user("mixed"));
    let above = applied(&service, &mixed, remove("ann"), Some(&alone)).await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    let within = Confirm::Typed("cat".to_owned());
    applied(&service, &mixed, remove("cat"), Some(&within))
        .await
        .unwrap();
    applied(&service, &ann, remove("ann"), Some(&alone))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "p1").await, ["bob administrator"]);
}
