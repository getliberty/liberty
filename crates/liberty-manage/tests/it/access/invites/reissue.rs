//! `invite.reissue` refusals: whoever may not hand out the code gets none,
//! and the stored code keeps accepting.

use liberty_core::InviteId;
use liberty_manage::{
    Action, CallContext, Error, Missing, Mode, Outcome, Requirement, Resource, ResourcePermission,
    Service, TargetLevel, invites,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{Lake, add_user, invite, lake, refused, stored};
use crate::fake::{http, mcp, robot};

const INVITE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectMembers,
    action: Action::Invite,
};

fn reissue(project: &str, invite: &InviteId) -> invites::Reissue {
    invites::Reissue {
        project: project.parse().unwrap(),
        invite: invite.clone(),
    }
}

/// A pending viewer invitation for Ann to `p1`, and its code.
async fn pending(service: &Service) -> (InviteId, String) {
    let admin = http(&robot("admin"));
    let issued = invite(service, &admin, "ann@example.test", "viewer")
        .await
        .unwrap();
    (issued.invitation.id, issued.code.expose().to_owned())
}

/// Ann accepts with `code`: the code still accepts.
async fn still_accepts(lake: &Lake, service: &Service, code: &str) {
    let ann = http(&add_user(lake, "ann", "ann@example.test").await);
    let accept = invites::Accept {
        code: invites::AcceptCode::new(code),
    };
    let joined = service.run(&ann, accept, Mode::Apply, None).await;
    assert!(matches!(joined, Ok(Outcome::Applied(_))), "{joined:?}");
}

/// The audit rows of `invite.reissue`.
async fn reissues(lake: &Lake) -> usize {
    let log = lake.log().await;
    let all = log.committed.iter().chain(&log.denied);
    all.filter(|row| row.command == "invite.reissue").count()
}

async fn run(
    service: &Service,
    ctx: &CallContext,
    cmd: invites::Reissue,
    mode: Mode,
) -> liberty_manage::Result<Outcome<invites::Issued>> {
    service.run(ctx, cmd, mode, None).await
}

#[sqlx::test(migrations = false)]
async fn invite_reissue_by_a_viewer_is_denied(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (id, code) = pending(&service).await;
    let viewer = mcp(&robot("viewer"));
    let denied = run(&service, &viewer, reissue("p1", &id), Mode::Apply).await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(INVITE)
            }
        )
    });
    assert_eq!(reissues(&lake).await, 1, "the denial is audited");
    still_accepts(&lake, &service, &code).await;
}

#[sqlx::test(migrations = false)]
async fn invite_reissue_in_a_foreign_project_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (id, code) = pending(&service).await;
    let admin = mcp(&robot("admin"));
    let foreign = run(&service, &admin, reissue("r1", &id), Mode::Apply).await;
    refused(foreign, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    still_accepts(&lake, &service, &code).await;
}

#[sqlx::test(migrations = false)]
async fn invite_reissue_above_the_callers_ceiling_rolls_the_new_code_back(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (id, code) = pending(&service).await;
    // An organization administrator holds `invite` on p1 but no role's
    // grants: a code for the viewer invitation would hand that role out.
    let orgadmin = mcp(&robot("orgadmin"));
    let above = run(&service, &orgadmin, reissue("p1", &id), Mode::Apply).await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    assert_eq!(reissues(&lake).await, 0, "nothing was committed");
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test viewer pending"]
    );
    still_accepts(&lake, &service, &code).await;
}

#[sqlx::test(migrations = false)]
async fn invite_reissue_dry_run_keeps_the_code(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let (id, code) = pending(&service).await;
    let admin = mcp(&robot("admin"));
    let planned = run(&service, &admin, reissue("p1", &id), Mode::DryRun).await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    assert_eq!(event.target().to_string(), id.as_str());
    let plan = serde_json::to_string(&event).unwrap();
    assert!(plan.contains("codeReplaced"), "{plan}");
    assert_eq!(reissues(&lake).await, 0, "a dry run writes no row");
    still_accepts(&lake, &service, &code).await;
}
