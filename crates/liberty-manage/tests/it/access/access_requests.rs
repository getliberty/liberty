//! Access requests (`access_request.*`) through the service pipeline over a
//! real store: asking, and where a requester stands (`create`); listing,
//! approving and declining (`review`).

mod approve_member;
mod create;
mod review;

use liberty_manage::access_requests::{AccessRequest, Create, Eligibility, RequestKind, State};
use liberty_manage::{CallContext, Handler, Mode, Outcome, ProjectRole, Result, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, organization_admin, project_member};

/// A store where robot `admin` administers `p1` and `r1`'s administrator is
/// `rival`, and `orgadmin` administers organization `acme`.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let members = [
        ("admin", project_member("p1", &[ProjectRole::Administrator])),
        ("rival", project_member("r1", &[ProjectRole::Administrator])),
        ("viewer", project_member("p1", &[ProjectRole::Viewer])),
        ("orgadmin", organization_admin("acme")),
    ];
    Lake::new(pool, connect, &members).await
}

/// Runs `command` as `ctx`, applied.
async fn run<C: Handler>(service: &Service, ctx: &CallContext, command: C) -> Result<C::Output> {
    match service.run(ctx, command, Mode::Apply, None).await? {
        Outcome::Applied(output) => Ok(output),
        Outcome::WouldApply(event) => panic!("applied, not planned: {event:?}"),
    }
}

/// `ctx` asks `project` for `kind`, with a note and the page it asks from.
async fn ask(
    service: &Service,
    ctx: &CallContext,
    project: &str,
    kind: RequestKind,
) -> Result<AccessRequest> {
    let mut create = Create::new(project.parse().unwrap(), kind);
    create.note = Some("secret note".to_owned());
    create.request_url = Some("https://studio.example.test/desk?secret=1".to_owned());
    if kind == RequestKind::Role {
        create.requested_role = Some("editor".to_owned());
    }
    run(service, ctx, create).await
}

/// Where `ctx` stands on asking `project` for access.
async fn state(service: &Service, ctx: &CallContext, project: &str) -> Eligibility {
    let state = State {
        project: project.parse().unwrap(),
    };
    run(service, ctx, state).await.unwrap()
}

/// Makes `user` a member of `project` as `role`.
async fn join(lake: &Lake, project: &str, user: &str, role: &str) {
    sqlx::query("INSERT INTO memberships (project_id, user_id, role_name) VALUES ($1, $2, $3)")
        .bind(project)
        .bind(user)
        .bind(role)
        .execute(lake.pool())
        .await
        .unwrap();
}

/// Ages every request of `user` by `days`.
async fn age(lake: &Lake, user: &str, days: i32) {
    sqlx::query(
        "UPDATE access_requests SET created_at = created_at - make_interval(days => $2)
         WHERE requested_by = $1",
    )
    .bind(user)
    .bind(days)
    .execute(lake.pool())
    .await
    .unwrap();
}

/// The role `user` holds in `project`, if a member.
async fn role_of(lake: &Lake, project: &str, user: &str) -> Option<String> {
    sqlx::query_scalar("SELECT role_name FROM memberships WHERE project_id = $1 AND user_id = $2")
        .bind(project)
        .bind(user)
        .fetch_optional(lake.pool())
        .await
        .unwrap()
}
