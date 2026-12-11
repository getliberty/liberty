//! `member.set_role`: who may give whom which role.

use liberty_manage::{
    Action, Error, Missing, Mode, Outcome, Requirement, Resource, ResourcePermission, TargetLevel,
    ValidationError, members,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, applied, change_of, lake, last_administrator, set_role, stored, user};
use crate::fake::{add_user, http, mcp, refused, robot};

const UPDATE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectMembers,
    action: Action::Update,
};

#[sqlx::test(migrations = false)]
async fn member_set_role_by_an_administrator_audits_ids_and_role_names_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let changed = applied(&service, &admin, set_role("bob", "viewer"), None).await;
    assert_eq!(
        changed.unwrap(),
        members::Summary {
            user_id: "bob".parse().unwrap(),
            role_name: "viewer".to_owned(),
        }
    );
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann administrator", "bob viewer", "cat viewer"]
    );
    let change = change_of(&lake, "member.set_role").await;
    let expected = serde_json::json!({
        "before": {"user": "bob", "role": "editor"},
        "after": {"user": "bob", "role": "viewer"},
    });
    let change: serde_json::Value = serde_json::from_str(&change).unwrap();
    assert_eq!(change, expected, "ids and role names, never an address");
    let log = lake.log().await;
    assert_eq!(log.committed[0].target, "bob");
    assert_eq!(log.committed[0].project_id.as_deref(), Some("p1"));
}

#[sqlx::test(migrations = false)]
async fn member_set_role_dry_run_plans_and_changes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let planned = service
        .run(&admin, set_role("bob", "viewer"), Mode::DryRun, None)
        .await
        .unwrap();
    let Outcome::WouldApply(event) = planned else {
        panic!("planned: {planned:?}");
    };
    let plan = serde_json::to_value(&event).unwrap();
    assert_eq!(plan["change"]["after"]["role"], "viewer", "{plan}");
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "a plan audits nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn member_set_role_by_a_viewer_is_denied(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let viewer = http(&robot("viewer"));
    let denied = applied(&service, &viewer, set_role("bob", "viewer"), None).await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(UPDATE)
            }
        )
    });
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    assert_eq!(lake.log().await.denied.len(), 1, "the denial is audited");
}

#[sqlx::test(migrations = false)]
async fn member_set_role_in_a_foreign_project_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    super::join(&lake, "r1", "bob", "editor").await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let mut foreign = set_role("bob", "viewer");
    foreign.project = "r1".parse().unwrap();
    let hidden = applied(&service, &admin, foreign, None).await;
    refused(hidden, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    assert_eq!(stored(&lake, "r1").await, ["bob editor"]);
}

#[sqlx::test(migrations = false)]
async fn member_set_role_of_a_non_member_or_a_robot_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    // `nobody` has no account; `r-bot` is a robot: member commands never
    // reach `robot_memberships`.
    for target in ["nobody", "r-bot"] {
        let missing = applied(&service, &admin, set_role(target, "viewer"), None).await;
        refused(missing, |error| {
            matches!(error, Error::NotFound(Missing::Member))
        });
    }
    let robot_roles: Vec<String> = sqlx::query_scalar(
        "SELECT unnest(role_names) FROM robot_memberships WHERE robot_id = 'r-bot'",
    )
    .fetch_all(lake.pool())
    .await
    .unwrap();
    assert_eq!(robot_roles, ["administrator"]);
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn member_set_role_refuses_a_malformed_or_unknown_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let malformed = applied(&service, &admin, set_role("bob", "no such role"), None).await;
    refused(malformed, |error| {
        matches!(
            error,
            Error::Invalid(ValidationError::Field { field: "role", .. })
        )
    });
    let unknown = applied(&service, &admin, set_role("bob", "translator"), None).await;
    refused(unknown, |error| {
        matches!(error, Error::NotFound(Missing::Role))
    });
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn member_set_role_rolls_back_when_the_audit_row_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    lake.fail_on("INSERT", "audit_events").await;
    let admin = http(&robot("admin"));
    let failed = applied(&service, &admin, set_role("bob", "viewer"), None).await;
    refused(failed, |error| matches!(error, Error::Store(_)));
    assert_eq!(stored(&lake, "p1").await, SEEDED, "the change rolled back");
}

#[sqlx::test(migrations = false)]
async fn member_set_role_ceiling_bounds_the_current_and_the_new_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    add_user(&lake, "dee", "dee@example.test").await;
    super::join(&lake, "p1", "dee", "administrator").await;
    let service = lake.service();
    // Holds the members grants, but not every grant of an administrator.
    let mixed = http(&user("mixed"));
    let promote = applied(&service, &mixed, set_role("cat", "administrator"), None).await;
    refused(
        promote,
        |error| matches!(error, Error::AboveRoleCeiling { role } if role == "administrator"),
    );
    let demote = applied(&service, &mixed, set_role("ann", "viewer"), None).await;
    refused(
        demote,
        |error| matches!(error, Error::AboveRoleCeiling { role } if role == "administrator"),
    );
    let within = applied(&service, &mixed, set_role("cat", "developer"), None).await;
    assert_eq!(within.unwrap().role_name, "developer");
    assert_eq!(
        stored(&lake, "p1").await,
        [
            "ann administrator",
            "bob editor",
            "cat developer",
            "dee administrator"
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn member_set_role_never_demotes_the_last_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    // Ann demotes herself: the robot administrator is not a direct member.
    let ann = mcp(&user("ann"));
    let alone = applied(&service, &ann, set_role("ann", "editor"), None).await;
    refused(alone, last_administrator);
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    let same = applied(&service, &ann, set_role("ann", "administrator"), None).await;
    assert_eq!(
        same.unwrap().role_name,
        "administrator",
        "no change, no refusal"
    );

    applied(&service, &ann, set_role("bob", "administrator"), None)
        .await
        .unwrap();
    let demoted = applied(&service, &ann, set_role("ann", "editor"), None).await;
    assert_eq!(demoted.unwrap().role_name, "editor");
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann editor", "bob administrator", "cat viewer"]
    );
}
