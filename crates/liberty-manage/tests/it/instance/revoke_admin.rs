//! `user.revoke_admin`: a removal of one instance administrator grant. A
//! dry run runs its check step: a user without the grant is refused, as
//! the change itself would be, and an administrator's plan changes nothing.

use liberty_manage::instance::{AdminBootstrap, RevokeAdmin};
use liberty_manage::{Error, Missing, Mode, Outcome};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, applied, operator, refused};

fn revoke(user: &str) -> RevokeAdmin {
    RevokeAdmin {
        user: user.parse().unwrap(),
    }
}

/// Whether `user` administers the instance.
async fn admin(lake: &Lake, user: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM instance_admins
                        WHERE principal_kind = 'user' AND principal_id = $1)",
    )
    .bind(user)
    .fetch_one(lake.pool())
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn revoke_admin_dry_run_checks_the_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    for id in ["ann", "bob"] {
        add_user(&lake, id, &format!("{id}@example.test")).await;
    }
    let service = lake.service();
    let bootstrap = AdminBootstrap {
        user: "ann".parse().unwrap(),
        organization: Some("acme".parse().unwrap()),
    };
    applied(&service, &operator(), bootstrap, None)
        .await
        .unwrap();

    let missing = service
        .run(&operator(), revoke("bob"), Mode::DryRun, None)
        .await;
    refused(missing, |error| {
        matches!(error, Error::NotFound(Missing::InstanceAdminGrant))
    });

    let planned = service
        .run(&operator(), revoke("ann"), Mode::DryRun, None)
        .await
        .unwrap();
    assert!(matches!(planned, Outcome::WouldApply(_)), "{planned:?}");
    assert!(admin(&lake, "ann").await, "a plan revokes nothing");
}
