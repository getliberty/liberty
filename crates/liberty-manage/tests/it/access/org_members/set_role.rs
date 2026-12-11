//! `org_member.set_role`: who may give whom which organization role.

use liberty_manage::{
    Action, Error, Missing, Mode, Outcome, Requirement, Resource, ResourcePermission, TargetLevel,
    ValidationError, org_members,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, admin, applied, change_of, lake, last_administrator, set_role, stored};
use crate::fake::{http, mcp, refused, robot};

const UPDATE: ResourcePermission = ResourcePermission {
    resource: Resource::OrganizationMembers,
    action: Action::Update,
};

#[sqlx::test(migrations = false)]
async fn org_set_role_by_an_administrator_audits_ids_and_role_names_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let changed = applied(
        &service,
        &mcp(&admin()),
        set_role("bob", "administrator"),
        None,
    )
    .await;
    assert_eq!(
        changed.unwrap(),
        org_members::Summary {
            user_id: "bob".parse().unwrap(),
            role_name: "administrator".to_owned(),
        }
    );
    assert_eq!(
        stored(&lake, "acme").await,
        ["ann administrator", "bob administrator"]
    );
    assert_eq!(
        change_of(&lake, "org_member.set_role").await,
        serde_json::json!({
            "before": {"user": "bob", "role": "member"},
            "after": {"user": "bob", "role": "administrator"},
        })
    );
    let log = lake.log().await;
    assert_eq!(log.committed[0].target, "bob");
    assert_eq!(log.committed[0].organization_id.as_deref(), Some("acme"));
    assert_eq!(log.committed[0].front_end, "mcp");
}

#[sqlx::test(migrations = false)]
async fn org_set_role_dry_run_plans_and_changes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let planned = service
        .run(
            &mcp(&admin()),
            set_role("bob", "administrator"),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    let Outcome::WouldApply(event) = planned else {
        panic!("planned: {planned:?}");
    };
    let plan = serde_json::to_value(&event).unwrap();
    assert_eq!(plan["change"]["after"]["role"], "administrator", "{plan}");
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "a plan audits nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn org_set_role_by_a_plain_member_is_denied_and_audited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let denied = applied(
        &service,
        &mcp(&robot("member")),
        set_role("bob", "administrator"),
        None,
    )
    .await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(UPDATE)
            }
        )
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert_eq!(lake.log().await.denied.len(), 1, "the denial is audited");
}

#[sqlx::test(migrations = false)]
async fn org_set_role_in_a_foreign_organization_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let hidden = applied(
        &service,
        &mcp(&robot("rival")),
        set_role("bob", "administrator"),
        None,
    )
    .await;
    refused(hidden, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Organization))
        )
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    let missing = org_members::SetRole {
        organization: "nowhere".parse().unwrap(),
        ..set_role("bob", "member")
    };
    let absent = applied(&service, &mcp(&admin()), missing, None).await;
    refused(absent, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Organization))
        )
    });
    assert_eq!(lake.log().await.denied.len(), 2, "both are audited denials");
}

#[sqlx::test(migrations = false)]
async fn org_set_role_of_a_non_member_is_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    for user in ["cat", "nobody", "ray"] {
        let result = applied(&service, &mcp(&admin()), set_role(user, "member"), None).await;
        refused(result, |error| {
            matches!(error, Error::NotFound(Missing::OrganizationMember))
        });
    }
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert_eq!(stored(&lake, "rival").await, ["ray administrator"]);
}

#[sqlx::test(migrations = false)]
async fn org_set_role_refuses_a_project_or_unknown_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    for role in ["editor", "viewer", "", "Administrator"] {
        let result = applied(&service, &mcp(&admin()), set_role("bob", role), None).await;
        refused(result, |error| {
            matches!(
                error,
                Error::Invalid(ValidationError::Field { field: "role", .. })
            )
        });
    }
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_set_role_keeps_the_last_administrator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let demoted = applied(&service, &mcp(&admin()), set_role("ann", "member"), None).await;
    refused(demoted, last_administrator);
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    // An administrator keeping its role is no demotion.
    applied(
        &service,
        &mcp(&admin()),
        set_role("ann", "administrator"),
        None,
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
async fn org_set_role_is_not_offered_over_http(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let refused_here = applied(
        &service,
        &http(&admin()),
        set_role("bob", "administrator"),
        None,
    )
    .await;
    refused(refused_here, |error| {
        matches!(error, Error::NotOffered { .. })
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_set_role_rolls_back_with_its_audit_row(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    lake.fail_on("UPDATE", "organization_memberships").await;
    let service = lake.service();
    let failed = applied(
        &service,
        &mcp(&admin()),
        set_role("bob", "administrator"),
        None,
    )
    .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(stored(&lake, "acme").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "no audit row without the change"
    );
}
