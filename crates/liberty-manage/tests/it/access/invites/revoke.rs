//! `invite.revoke` and `invite.reissue`: a pending invitation stops
//! accepting, or accepts with a new code only.

use liberty_core::InviteId;
use liberty_manage::{Confirm, Error, Missing, Mode, Outcome, TargetLevel, invites};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{add_user, invite, lake, refused, stored};
use crate::fake::{http, mcp, robot};

fn revoke(invite: &InviteId) -> invites::Revoke {
    invites::Revoke {
        project: "p1".parse().unwrap(),
        invite: invite.clone(),
    }
}

fn accept(code: &str) -> invites::Accept {
    invites::Accept {
        code: invites::AcceptCode::new(code),
    }
}

#[sqlx::test(migrations = false)]
async fn invite_missing_is_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let unknown: InviteId = "nope".parse().unwrap();
    let reissue = invites::Reissue {
        project: "p1".parse().unwrap(),
        invite: unknown.clone(),
    };
    let reissued = service.run(&admin, reissue, Mode::Apply, None).await;
    refused(reissued, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
    let confirm = Confirm::Typed(unknown.to_string());
    let revoked = service
        .run(&admin, revoke(&unknown), Mode::Apply, Some(&confirm))
        .await;
    refused(revoked, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
}

#[sqlx::test(migrations = false)]
async fn invite_revoke_refuses_a_stale_confirmation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let issued = invite(&service, &admin, "ann@example.test", "viewer")
        .await
        .unwrap();
    let id = issued.invitation.id;
    let ask = async || match service.run(&admin, revoke(&id), Mode::Apply, None).await {
        Err(Error::ConfirmationRequired(question)) => Confirm::Answered(question.answered()),
        other => panic!("{other:?}"),
    };
    let answer = ask().await;
    // Another row under the same id: as if it were revoked and created again.
    sqlx::query("UPDATE invitations SET created_at = created_at + interval '1 second'")
        .execute(lake.pool())
        .await
        .unwrap();
    let stale = service
        .run(&admin, revoke(&id), Mode::Apply, Some(&answer))
        .await;
    refused(stale, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test viewer pending"]
    );

    let planned = service.run(&admin, revoke(&id), Mode::DryRun, None).await;
    assert!(matches!(planned, Ok(Outcome::WouldApply(_))), "{planned:?}");
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test viewer pending"]
    );

    let current = ask().await;
    let revoked = service
        .run(&admin, revoke(&id), Mode::Apply, Some(&current))
        .await;
    assert_eq!(revoked.unwrap(), Outcome::Applied(()));
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test viewer revoked"]
    );
    let replay = service
        .run(&admin, revoke(&id), Mode::Apply, Some(&current))
        .await;
    refused(replay, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
    let user = http(&add_user(&lake, "ann", "ann@example.test").await);
    let spent = service
        .run(&user, accept(issued.code.expose()), Mode::Apply, None)
        .await;
    refused(spent, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
}

#[sqlx::test(migrations = false)]
async fn invite_reissue_invalidates_the_old_code(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let first = invite(&service, &admin, "ann@example.test", "viewer")
        .await
        .unwrap();
    let reissue = invites::Reissue {
        project: "p1".parse().unwrap(),
        invite: first.invitation.id.clone(),
    };
    let Outcome::Applied(second) = service
        .run(&admin, reissue, Mode::Apply, None)
        .await
        .unwrap()
    else {
        panic!("applied");
    };
    assert_eq!(second.invitation.id, first.invitation.id);
    assert_ne!(second.code, first.code);
    let user = http(&add_user(&lake, "ann", "ann@example.test").await);
    let old = service
        .run(&user, accept(first.code.expose()), Mode::Apply, None)
        .await;
    refused(old, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
    let joined = service
        .run(&user, accept(second.code.expose()), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(
        joined,
        Outcome::Applied(invites::Joined {
            project: "p1".parse().unwrap(),
            role_name: "viewer".to_owned(),
        })
    );
    let log = lake.log().await;
    let reissued = log
        .committed
        .iter()
        .find(|row| row.command == "invite.reissue");
    let change = reissued.and_then(|row| row.change.as_deref()).unwrap();
    assert!(!change.contains(second.code.expose()), "{change}");
}

#[sqlx::test(migrations = false)]
async fn invite_revoke_by_a_viewer_or_in_a_foreign_project_changes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let issued = invite(&service, &admin, "ann@example.test", "viewer")
        .await
        .unwrap();
    let id = issued.invitation.id;
    let confirm = Confirm::Typed(id.to_string());
    let viewer = mcp(&robot("viewer"));
    let denied = service
        .run(&viewer, revoke(&id), Mode::Apply, Some(&confirm))
        .await;
    refused(denied, |error| matches!(error, Error::Forbidden { .. }));
    let mut foreign = revoke(&id);
    foreign.project = "r1".parse().unwrap();
    let hidden = service
        .run(&admin, foreign, Mode::Apply, Some(&confirm))
        .await;
    refused(hidden, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann@example.test viewer pending"]
    );
    let log = lake.log().await;
    let revokes = log
        .committed
        .iter()
        .filter(|row| row.command == "invite.revoke");
    assert_eq!(revokes.count(), 0);
}

#[sqlx::test(migrations = false)]
async fn invite_revoke_enforces_role_ceiling(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service =
        liberty_manage::Service::for_store(&lake.store(), liberty_core::ManagementLimits::DEFAULT)
            .unwrap();
    let admin = add_user(&lake, "admin-u", "admin-u@example.test").await;
    let dev = add_user(&lake, "dev-u", "dev-u@example.test").await;
    for (user, role) in [("admin-u", "administrator"), ("dev-u", "developer")] {
        sqlx::query(
            "INSERT INTO memberships (project_id, user_id, role_name) VALUES ('p1', $1, $2)",
        )
        .bind(user)
        .bind(role)
        .execute(lake.pool())
        .await
        .unwrap();
    }

    let admin_inv = invite(
        &service,
        &http(&admin),
        "boss@example.test",
        "administrator",
    )
    .await
    .unwrap();
    let editor_inv = invite(&service, &http(&admin), "ed@example.test", "editor")
        .await
        .unwrap();

    // Developer cannot revoke a pending administrator invitation (HTTP Apply, DryRun, or MCP).
    for (ctx, mode, confirm) in [
        (http(&dev), Mode::DryRun, None),
        (http(&dev), Mode::Apply, None),
        (
            mcp(&dev),
            Mode::Apply,
            Some(Confirm::Typed(admin_inv.invitation.id.to_string())),
        ),
    ] {
        let refused_revoke = service
            .run(
                &ctx,
                revoke(&admin_inv.invitation.id),
                mode,
                confirm.as_ref(),
            )
            .await;
        refused(
            refused_revoke,
            |error| matches!(error, Error::AboveRoleCeiling { role } if role == "administrator"),
        );
    }
    assert_eq!(
        stored(&lake, "p1").await,
        [
            "boss@example.test administrator pending",
            "ed@example.test editor pending",
        ]
    );

    // Developer CAN still revoke an editor invitation within its ceiling.
    let dev_revoked = service
        .run(
            &http(&dev),
            revoke(&editor_inv.invitation.id),
            Mode::Apply,
            None,
        )
        .await;
    assert_eq!(dev_revoked.unwrap(), Outcome::Applied(()));

    // Administrator CAN revoke the administrator invitation.
    let admin_revoked = service
        .run(
            &http(&admin),
            revoke(&admin_inv.invitation.id),
            Mode::Apply,
            None,
        )
        .await;
    assert_eq!(admin_revoked.unwrap(), Outcome::Applied(()));
    assert_eq!(
        stored(&lake, "p1").await,
        [
            "boss@example.test administrator revoked",
            "ed@example.test editor revoked",
        ]
    );
}
