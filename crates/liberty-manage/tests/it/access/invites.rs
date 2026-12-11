//! Project invitations (`invite.*`, task MU3) through the service pipeline
//! over a real store: issuing and its refusals (`issue`), revoking and
//! reissuing (`revoke`), reissue's refusals (`reissue`), and accepting
//! (`accept`).

mod accept;
mod issue;
mod reissue;
mod revoke;

use liberty_manage::{CallContext, Mode, Outcome, ProjectRole, Result, Service, invites};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, organization_admin, project_member, refused};

/// A store where robot `admin` administers `p1`, `viewer` views it and
/// `orgadmin` administers organization `acme` (which owns `p1` and `p2`).
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let members = [
        ("admin", project_member("p1", &[ProjectRole::Administrator])),
        ("viewer", project_member("p1", &[ProjectRole::Viewer])),
        ("orgadmin", organization_admin("acme")),
    ];
    Lake::new(pool, connect, &members).await
}

/// Invites `email` to `p1` as `role`, as `ctx`.
async fn invite(
    service: &Service,
    ctx: &CallContext,
    email: &str,
    role: &str,
) -> Result<invites::Issued> {
    let create = invites::Create::new("p1".parse().unwrap(), email, role);
    match service.run(ctx, create, Mode::Apply, None).await? {
        Outcome::Applied(issued) => Ok(issued),
        Outcome::WouldApply(event) => panic!("applied, not planned: {event:?}"),
    }
}

/// No invitations stored.
const NONE: [&str; 0] = [];

/// The invitations stored for `project`, as `<email> <role> <status>`.
async fn stored(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT email || ' ' || role_name || ' ' ||
                CASE WHEN accepted_at IS NOT NULL THEN 'accepted'
                     WHEN revoked_at IS NOT NULL THEN 'revoked' ELSE 'pending' END
         FROM invitations WHERE project_id = $1 ORDER BY created_at",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}
