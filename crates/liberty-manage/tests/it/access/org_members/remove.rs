//! `org_member.remove`: a confirmed removal, bound to the membership row.

use liberty_manage::{
    Action, CallContext, Confirm, Error, Missing, Mode, Outcome, Requirement, Resource,
    ResourcePermission, Service, TargetLevel,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, admin, applied, change_of, join, lake, last_administrator, remove, stored};
use crate::fake::{mcp, operator, refused, robot};

const DELETE: ResourcePermission = ResourcePermission {
    resource: Resource::OrganizationMembers,
    action: Action::Delete,
};

/// Asks to remove `user` as `ctx`: the question's answer.
async fn asked(service: &Service, ctx: &CallContext, user: &str) -> Confirm {
    match service.run(ctx, remove(user), Mode::Apply, None).await {
        Err(Error::ConfirmationRequired(question)) => {
            assert_eq!(question.subject.to_string(), user);
            assert_eq!(question.place.to_string(), "acme");
            Confirm::Answered(question.answered())
        }
        other => panic!("asked: {other:?}"),
    }
}

#[sqlx::test(migrations = false)]
async fn org_remove_asks_then_removes_and_audits(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ctx = mcp(&admin());
    let answer = asked(&service, &ctx, "bob").await;
    assert_eq!(
        stored(&lake, "acme").await,
        SEEDED,
        "asking removes nothing"
    );
    applied(&service, &ctx, remove("bob"), Some(&answer))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "acme").await, ["ann administrator"]);
    assert_eq!(
        change_of(&lake, "org_member.remove").await,
        serde_json::json!({"before": {"user": "bob", "role": "member"}})
    );
    let replay = applied(&service, &ctx, remove("bob"), Some(&answer)).await;
    refused(replay, |error| {
        matches!(error, Error::NotFound(Missing::OrganizationMember))
    });
}

#[sqlx::test(migrations = false)]
async fn org_remove_refuses_a_stale_confirmation(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ctx = mcp(&admin());
    let answer = asked(&service, &ctx, "bob").await;
    // Removed and added again between question and answer: another row.
    sqlx::query("DELETE FROM organization_memberships WHERE user_id = 'bob'")
        .execute(lake.pool())
        .await
        .unwrap();
    join(&lake, "acme", "bob", "member").await;
    let stale = applied(&service, &ctx, remove("bob"), Some(&answer)).await;
    refused(stale, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_remove_keeps_the_last_administrator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let confirm = Confirm::Typed("ann".to_owned());
    let removed = applied(&service, &operator(), remove("ann"), Some(&confirm)).await;
    refused(removed, last_administrator);
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_remove_needs_the_typed_id(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let wrong = Confirm::Typed("ann".to_owned());
    let unconfirmed = applied(&service, &operator(), remove("bob"), Some(&wrong)).await;
    refused(unconfirmed, |error| {
        matches!(error, Error::ConfirmationRequired(_))
    });
    let missing = applied(&service, &operator(), remove("cat"), None).await;
    refused(missing, |error| {
        matches!(error, Error::NotFound(Missing::OrganizationMember))
    });
    let typed = Confirm::Typed("bob".to_owned());
    applied(&service, &operator(), remove("bob"), Some(&typed))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "acme").await, ["ann administrator"]);
}

#[sqlx::test(migrations = false)]
async fn org_remove_dry_run_plans_and_removes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let planned = service
        .run(&mcp(&admin()), remove("bob"), Mode::DryRun, None)
        .await
        .unwrap();
    let Outcome::WouldApply(event) = planned else {
        panic!("planned: {planned:?}");
    };
    let plan = serde_json::to_value(&event).unwrap();
    assert_eq!(plan["command"], "org_member.remove", "{plan}");
    assert_eq!(plan["target"], "bob", "{plan}");
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "a plan audits nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn org_remove_by_a_plain_member_is_denied(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let typed = Confirm::Typed("bob".to_owned());
    let denied = applied(
        &service,
        &mcp(&robot("member")),
        remove("bob"),
        Some(&typed),
    )
    .await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(DELETE)
            }
        )
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert_eq!(lake.log().await.denied.len(), 1, "the denial is audited");
}

#[sqlx::test(migrations = false)]
async fn org_remove_in_a_foreign_or_missing_organization_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let typed = Confirm::Typed("bob".to_owned());
    let hidden = applied(&service, &mcp(&robot("rival")), remove("bob"), Some(&typed)).await;
    let missing = liberty_manage::org_members::Remove {
        organization: "nowhere".parse().unwrap(),
        ..remove("bob")
    };
    let absent = applied(&service, &mcp(&admin()), missing, Some(&typed)).await;
    for result in [hidden, absent] {
        refused(result, |error| {
            matches!(
                error,
                Error::NotFound(Missing::Target(TargetLevel::Organization))
            )
        });
    }
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_remove_rolls_back_with_its_audit_row(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    lake.fail_on("DELETE", "organization_memberships").await;
    let service = lake.service();
    let typed = Confirm::Typed("bob".to_owned());
    let failed = applied(&service, &operator(), remove("bob"), Some(&typed)).await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "no audit row without the change"
    );
}
