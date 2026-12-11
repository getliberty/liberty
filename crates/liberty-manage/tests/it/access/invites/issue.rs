//! `invite.create` and `invite.list`: who may invite whom, as what.

use liberty_manage::{
    Action, Conflict, Error, Missing, Mode, Outcome, ProjectRole, Requirement, Resource,
    ResourcePermission, TargetLevel, invites,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{NONE, invite, lake, refused, stored};
use crate::fake::{http, mcp, project_member, robot};

const INVITE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectMembers,
    action: Action::Invite,
};

#[sqlx::test(migrations = false)]
async fn invite_by_an_administrator_answers_the_code_once_and_audits_ids_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let issued = invite(&service, &admin, "ann@example.test", "editor")
        .await
        .unwrap();
    let code = issued.code.expose().to_owned();
    assert_eq!(code.len(), 64);
    assert_eq!(issued.invitation.status, invites::InviteStatus::Pending);
    assert_eq!(issued.invitation.role_name, "editor");
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test editor pending"]
    );

    let list = invites::List {
        project: "p1".parse().unwrap(),
        after: None,
        limit: None,
    };
    let listed = service.run(&admin, list, Mode::Apply, None).await.unwrap();
    assert_eq!(listed, Outcome::Applied(vec![issued.invitation.clone()]));
    let shown = serde_json::to_string(&listed_value(listed)).unwrap();
    assert!(!shown.contains(&code), "a list never shows a code");

    let log = lake.log().await;
    let [row] = log.committed.as_slice() else {
        panic!("one audit row: {log:?}");
    };
    assert_eq!(row.command, "invite.create");
    assert_eq!(row.target, issued.invitation.id.as_str());
    let change = row.change.as_deref().unwrap();
    assert!(change.contains("pending"), "{change}");
    assert!(
        !change.contains(&code) && !change.contains("ann@"),
        "{change}"
    );
}

fn listed_value(listed: Outcome<Vec<invites::Invitation>>) -> Vec<invites::Invitation> {
    match listed {
        Outcome::Applied(list) => list,
        Outcome::WouldApply(event) => panic!("{event:?}"),
    }
}

#[sqlx::test(migrations = false)]
async fn invite_by_a_viewer_is_denied(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let viewer = http(&robot("viewer"));
    let denied = invite(&service, &viewer, "ann@example.test", "viewer").await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(INVITE)
            }
        )
    });
    assert_eq!(stored(&lake, "p1").await, NONE);
    assert_eq!(lake.log().await.denied.len(), 1, "the denial is audited");
}

#[sqlx::test(migrations = false)]
async fn invite_to_a_foreign_project_is_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let create = invites::Create::new("r1".parse().unwrap(), "ann@example.test", "viewer");
    let foreign = service.run(&admin, create, Mode::Apply, None).await;
    refused(foreign, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    assert_eq!(stored(&lake, "r1").await, NONE);
}

#[sqlx::test(migrations = false)]
async fn invite_role_cannot_exceed_inviter(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    // An organization administrator holds `invite` on every project of it,
    // but not the grants of any project role.
    let orgadmin = http(&robot("orgadmin"));
    for role in ["administrator", "viewer", "translator"] {
        let above = invite(&service, &orgadmin, "ann@example.test", role).await;
        refused(above, |error| {
            matches!(error, Error::AboveRoleCeiling { .. })
        });
    }
    assert_eq!(stored(&lake, "p1").await, NONE, "nothing was issued");
    let admin = http(&robot("admin"));
    invite(&service, &admin, "ann@example.test", "administrator")
        .await
        .unwrap();
    let missing = invite(&service, &admin, "bob@example.test", "translator").await;
    refused(missing, |error| {
        matches!(error, Error::NotFound(Missing::Role))
    });
    let bad = invite(&service, &admin, " bob@example.test", "viewer").await;
    refused(bad, |error| matches!(error, Error::Invalid(_)));
    for malformed in [
        "",
        "not-an-email",
        "not an email",
        "user@",
        "user@localhost",
    ] {
        let refused_email = invite(&service, &admin, malformed, "viewer").await;
        refused(refused_email, |error| matches!(error, Error::Invalid(_)));
    }
}

#[sqlx::test(migrations = false)]
async fn invite_duplicate_pending_address_conflicts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    invite(&service, &admin, "Ann@Example.test", "viewer")
        .await
        .unwrap();
    let again = invite(&service, &admin, "ann@example.TEST", "editor").await;
    refused(again, |error| {
        matches!(error, Error::Conflict(Conflict::PendingInvitation))
    });
    assert_eq!(
        Error::Conflict(Conflict::PendingInvitation).http_status(),
        409
    );
    assert_eq!(
        stored(&lake, "p1").await,
        ["Ann@Example.test viewer pending"]
    );
    assert_eq!(
        lake.log().await.committed.len(),
        1,
        "the refusal wrote nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn invite_dry_run_writes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let create = invites::Create::new("p1".parse().unwrap(), "ann@example.test", "viewer");
    let id = create.id().clone();
    let planned = service.run(&admin, create, Mode::DryRun, None).await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    assert_eq!(event.target().to_string(), id.as_str());
    assert_eq!(stored(&lake, "p1").await, NONE);
    let log = lake.log().await;
    assert!(log.committed.is_empty() && log.denied.is_empty());
}

#[sqlx::test(migrations = false)]
async fn invite_create_rolls_back_when_its_audit_row_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    // The invitation is inserted first; the audit row is the last statement.
    lake.fail_on("INSERT", "audit_events").await;
    let failed = invite(&service, &admin, "ann@example.test", "viewer").await;
    refused(failed, |error| matches!(error, Error::Store(_)));
    assert_eq!(stored(&lake, "p1").await, NONE, "the insert rolled back");
    let log = lake.log().await;
    assert!(log.committed.is_empty() && log.denied.is_empty());
}

/// A Developer invites (decision `2026-12-18-owner-decisions-resolved`,
/// F2), never above its own role.
#[sqlx::test(migrations = false)]
async fn a_developer_invites_below_administrator(pool: PgPoolOptions, connect: PgConnectOptions) {
    // A user: a robot's Developer role is capped to Editor's.
    let dev = liberty_manage::Principal::User("dev".parse().unwrap());
    let members = [(dev.clone(), project_member("p1", &[ProjectRole::Developer]))];
    let lake = crate::fake::Lake::with_principals(pool, connect, &members).await;
    let service = lake.service();
    let developer = http(&dev);
    invite(&service, &developer, "ann@example.test", "editor")
        .await
        .unwrap();
    let above = invite(&service, &developer, "bob@example.test", "administrator").await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test editor pending"]
    );
}
