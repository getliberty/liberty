//! `access_request.list`, `.approve` and `.decline`: who may answer which
//! request, with which role, and that the answer and the membership change
//! together. Approvers answer over the CLI and MCP (Sanity has no HTTP
//! route for it).

use liberty_manage::access_requests::{
    AccessRequest, Approve, Decline, Eligibility, List, RequestKind, RequestStatus,
};
use liberty_manage::{CallContext, Conflict, Error, Missing, Mode, Outcome, Service, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{age, ask, join, lake, role_of, run, state};
use crate::fake::{Lake, add_user, http, mcp, refused, robot};

fn approve(request: &AccessRequest, role: Option<&str>) -> Approve {
    Approve {
        project: request.project.clone(),
        request: request.id.clone(),
        role: role.map(str::to_owned),
    }
}

fn decline(request: &AccessRequest) -> Decline {
    Decline {
        project: request.project.clone(),
        request: request.id.clone(),
    }
}

/// Ann, asking `p1` for access.
async fn asking(lake: &Lake, service: &Service) -> (CallContext, AccessRequest) {
    let ann = http(&add_user(lake, "ann", "ann@example.test").await);
    let asked = ask(service, &ann, "p1", RequestKind::Access).await.unwrap();
    (ann, asked)
}

#[sqlx::test(migrations = false)]
async fn access_request_approve_joins_with_the_role_and_audits_ids_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (ann, asked) = asking(&lake, &service).await;
    let admin = mcp(&robot("admin"));
    let list = List {
        project: "p1".parse().unwrap(),
        after: None,
        limit: None,
    };
    assert_eq!(
        run(&service, &admin, list).await.unwrap(),
        std::slice::from_ref(&asked)
    );

    let approved = run(&service, &admin, approve(&asked, Some("editor")))
        .await
        .unwrap();
    assert_eq!(approved.status, RequestStatus::Accepted);
    assert_eq!(approved.updated_by, "admin");
    assert_eq!(role_of(&lake, "p1", "ann").await.as_deref(), Some("editor"));
    assert_eq!(
        state(&service, &ann, "p1").await,
        Eligibility::AlreadyMember
    );

    let log = lake.log().await;
    let row = log.committed.last().unwrap();
    assert_eq!(row.command, "access_request.approve");
    assert_eq!(row.target, asked.id.as_str());
    assert_eq!(row.project_id.as_deref(), Some("p1"));
    let change = row.change.as_deref().unwrap();
    assert!(
        change.contains("accepted") && change.contains("ann"),
        "{change}"
    );
    assert!(
        !change.contains("secret") && !change.contains("editor"),
        "{change}"
    );

    let again = run(&service, &admin, approve(&asked, Some("editor"))).await;
    refused(again, |e| {
        matches!(e, Error::Conflict(Conflict::RequestAnswered))
    });
}

#[sqlx::test(migrations = false)]
async fn access_request_role_change_takes_the_asked_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    join(&lake, "p1", "ann", "viewer").await;
    let asked = ask(&service, &ann, "p1", RequestKind::Role).await.unwrap();
    let admin = mcp(&robot("admin"));
    run(&service, &admin, approve(&asked, None)).await.unwrap();
    assert_eq!(role_of(&lake, "p1", "ann").await.as_deref(), Some("editor"));
}

#[sqlx::test(migrations = false)]
async fn access_request_approval_is_bounded_by_the_approvers_ceiling(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    // An organization administrator holds `invite` on p1 but no project
    // role's grants: the ceiling admits no role (decision
    // 2026-12-17-invitation-commands).
    let orgadmin = mcp(&robot("orgadmin"));
    let above = run(&service, &orgadmin, approve(&asked, Some("viewer"))).await;
    refused(above, |e| matches!(e, Error::AboveRoleCeiling { .. }));
    let viewer = mcp(&robot("viewer"));
    let denied = run(&service, &viewer, approve(&asked, Some("viewer"))).await;
    refused(denied, |e| matches!(e, Error::Forbidden { .. }));
    let admin = mcp(&robot("admin"));
    let no_role = run(&service, &admin, approve(&asked, None)).await;
    refused(no_role, |e| matches!(e, Error::Invalid(_)));
    let unknown = run(&service, &admin, approve(&asked, Some("no-such-role"))).await;
    refused(unknown, |e| matches!(e, Error::NotFound(Missing::Role)));
    assert_eq!(role_of(&lake, "p1", "ann").await, None, "nothing changed");
    let listed = List {
        project: "p1".parse().unwrap(),
        after: None,
        limit: None,
    };
    let [still] = run(&service, &admin, listed)
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(still.status, RequestStatus::Pending);
}

#[sqlx::test(migrations = false)]
async fn access_request_foreign_missing_and_answered_requests_are_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    let rival = mcp(&robot("rival"));
    let foreign = run(&service, &rival, approve(&asked, Some("viewer"))).await;
    refused(foreign, |e| {
        matches!(e, Error::NotFound(Missing::Target(TargetLevel::Project)))
    });
    let mut elsewhere = approve(&asked, Some("viewer"));
    elsewhere.project = "r1".parse().unwrap();
    let missing = run(&service, &rival, elsewhere).await;
    refused(missing, |e| {
        matches!(e, Error::NotFound(Missing::AccessRequest))
    });

    let admin = mcp(&robot("admin"));
    let declined = run(&service, &admin, decline(&asked)).await.unwrap();
    assert_eq!(declined.status, RequestStatus::Declined);
    let stale = run(&service, &admin, approve(&asked, Some("viewer"))).await;
    refused(stale, |e| {
        matches!(e, Error::Conflict(Conflict::RequestAnswered))
    });
    let twice = run(&service, &admin, decline(&asked)).await;
    refused(twice, |e| {
        matches!(e, Error::Conflict(Conflict::RequestAnswered))
    });
    assert_eq!(role_of(&lake, "p1", "ann").await, None);
}

#[sqlx::test(migrations = false)]
async fn access_request_expired_or_joined_requests_are_not_approved(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    let admin = mcp(&robot("admin"));
    join(&lake, "p1", "ann", "viewer").await;
    let member = run(&service, &admin, approve(&asked, Some("editor"))).await;
    refused(member, |e| {
        matches!(e, Error::Conflict(Conflict::RequesterIsMember))
    });
    assert_eq!(role_of(&lake, "p1", "ann").await.as_deref(), Some("viewer"));
    age(&lake, "ann", 15).await;
    let expired = run(&service, &admin, approve(&asked, Some("editor"))).await;
    refused(expired, |e| {
        matches!(e, Error::Conflict(Conflict::RequestExpired))
    });
}

/// The status of every request to `p1`, as `admin` lists them.
async fn statuses(service: &Service) -> Vec<RequestStatus> {
    let list = List {
        project: "p1".parse().unwrap(),
        after: None,
        limit: None,
    };
    let admin = mcp(&robot("admin"));
    let listed = run(service, &admin, list).await.unwrap();
    listed.into_iter().map(|request| request.status).collect()
}

/// The audit rows `command` committed.
async fn applied(lake: &Lake, command: &str) -> usize {
    let log = lake.log().await;
    log.committed
        .iter()
        .filter(|row| row.command == command)
        .count()
}

#[sqlx::test(migrations = false)]
async fn access_request_dry_runs_plan_the_answer_and_change_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    let admin = mcp(&robot("admin"));
    let approving = service
        .run(&admin, approve(&asked, Some("editor")), Mode::DryRun, None)
        .await;
    let Ok(Outcome::WouldApply(plan)) = approving else {
        panic!("{approving:?}");
    };
    assert_eq!(plan.target().to_string(), asked.id.as_str());
    let declining = service
        .run(&admin, decline(&asked), Mode::DryRun, None)
        .await;
    assert!(
        matches!(declining, Ok(Outcome::WouldApply(_))),
        "{declining:?}"
    );
    assert_eq!(role_of(&lake, "p1", "ann").await, None);
    assert_eq!(statuses(&service).await, [RequestStatus::Pending]);
    for command in ["access_request.approve", "access_request.decline"] {
        assert_eq!(applied(&lake, command).await, 0, "{command}");
    }
}

#[sqlx::test(migrations = false)]
async fn access_request_decline_needs_the_members_update_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    let viewer = mcp(&robot("viewer"));
    let denied = run(&service, &viewer, decline(&asked)).await;
    refused(denied, |e| matches!(e, Error::Forbidden { .. }));
    assert_eq!(statuses(&service).await, [RequestStatus::Pending]);
    assert_eq!(lake.log().await.denied.len(), 1, "the denial is audited");
}

#[sqlx::test(migrations = false)]
async fn access_request_approve_rolls_back_the_membership_when_closing_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (_, asked) = asking(&lake, &service).await;
    // Approve inserts the membership first, then closes the request.
    lake.fail_on("UPDATE", "access_requests").await;
    let admin = mcp(&robot("admin"));
    let failed = run(&service, &admin, approve(&asked, Some("editor"))).await;
    refused(failed, |e| matches!(e, Error::Store(_)));
    assert_eq!(role_of(&lake, "p1", "ann").await, None, "no membership");
    assert_eq!(
        applied(&lake, "access_request.approve").await,
        0,
        "no audit row"
    );
    assert_eq!(statuses(&service).await, [RequestStatus::Pending]);
}
