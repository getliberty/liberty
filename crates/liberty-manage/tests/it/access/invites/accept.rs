//! `invite.accept`: once, before expiry, by the invited address, granting
//! exactly the invited role.

use liberty_manage::{Conflict, Error, Missing, Mode, Outcome, Requirement, invites};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{add_user, invite, lake, refused, stored};
use crate::fake::{http, mcp, robot};

fn accept(code: &invites::AcceptCode) -> invites::Accept {
    invites::Accept { code: code.clone() }
}

/// The role `user` holds in `project`, if a member.
async fn role_of(lake: &crate::fake::Lake, project: &str, user: &str) -> Option<String> {
    sqlx::query_scalar("SELECT role_name FROM memberships WHERE project_id = $1 AND user_id = $2")
        .bind(project)
        .bind(user)
        .fetch_optional(lake.pool())
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn invite_accept_is_single_use_and_grants_exactly_the_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let issued = invite(&service, &admin, "Ann@Example.test", "contributor")
        .await
        .unwrap();
    let bob = http(&add_user(&lake, "bob", "bob@example.test").await);
    let other = service
        .run(&bob, accept(&issued.code), Mode::Apply, None)
        .await;
    refused(other, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
    let robot_accepts = service
        .run(
            &http(&robot("admin")),
            accept(&issued.code),
            Mode::Apply,
            None,
        )
        .await;
    refused(robot_accepts, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Holder
            }
        )
    });
    assert_eq!(
        stored(&lake, "p1").await,
        ["Ann@Example.test contributor pending"]
    );

    let ann = http(&add_user(&lake, "ann", "ann@example.TEST").await);
    let joined = service
        .run(&ann, accept(&issued.code), Mode::Apply, None)
        .await;
    assert_eq!(
        joined.unwrap(),
        Outcome::Applied(invites::Joined {
            project: "p1".parse().unwrap(),
            role_name: "contributor".to_owned(),
        })
    );
    assert_eq!(
        role_of(&lake, "p1", "ann").await.as_deref(),
        Some("contributor")
    );
    assert_eq!(
        stored(&lake, "p1").await,
        ["Ann@Example.test contributor accepted"]
    );
    let again = service
        .run(&ann, accept(&issued.code), Mode::Apply, None)
        .await;
    refused(again, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });

    let log = lake.log().await;
    let row = log
        .committed
        .iter()
        .find(|row| row.command == "invite.accept");
    let change = row.and_then(|row| row.change.as_deref()).unwrap();
    assert!(change.contains(issued.invitation.id.as_str()), "{change}");
    assert!(
        !change.contains(issued.code.expose()) && !change.contains("Ann@"),
        "{change}"
    );
}

#[sqlx::test(migrations = false)]
async fn invite_accept_refuses_an_expired_code_and_a_member(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let expiring = invite(&service, &admin, "ann@example.test", "viewer")
        .await
        .unwrap();
    sqlx::query("UPDATE invitations SET expires_at = now() - interval '1 second'")
        .execute(lake.pool())
        .await
        .unwrap();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    let expired = service
        .run(&ann, accept(&expiring.code), Mode::Apply, None)
        .await;
    refused(expired, |error| {
        matches!(error, Error::NotFound(Missing::Invitation))
    });
    assert_eq!(role_of(&lake, "p1", "ann").await, None);

    let bob = http(&add_user(&lake, "bob", "bob@example.test").await);
    let member = invite(&service, &admin, "bob@example.test", "editor")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO memberships (project_id, user_id, role_name) VALUES ('p1', 'bob', 'viewer')",
    )
    .execute(lake.pool())
    .await
    .unwrap();
    let already = service
        .run(&bob, accept(&member.code), Mode::Apply, None)
        .await;
    refused(already, |error| {
        matches!(error, Error::Conflict(Conflict::AlreadyMember))
    });
    assert_eq!(role_of(&lake, "p1", "bob").await.as_deref(), Some("viewer"));
    assert!(
        stored(&lake, "p1")
            .await
            .contains(&"bob@example.test editor pending".to_owned()),
        "a refused accept spends nothing"
    );
}

/// Accepting re-checks the inviter: once it no longer holds a role whose
/// ceiling covers the invited one, the invitation is refused and stays
/// pending (decision `2026-12-18-authorization-fixes`). Memberships come
/// from the store here.
#[sqlx::test(migrations = false)]
async fn invite_accept_refuses_an_invitation_its_inviter_could_no_longer_give(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service =
        liberty_manage::Service::for_store(&lake.store(), liberty_core::ManagementLimits::DEFAULT)
            .unwrap();
    let ivy = add_user(&lake, "ivy", "ivy@example.test").await;
    let set_ivy = |role: &'static str| {
        sqlx::query(
            "INSERT INTO memberships (project_id, user_id, role_name) VALUES ('p1', 'ivy', $1)
             ON CONFLICT (project_id, user_id) DO UPDATE SET role_name = EXCLUDED.role_name",
        )
        .bind(role)
        .execute(lake.pool())
    };
    set_ivy("administrator").await.unwrap();
    let issued = invite(&service, &http(&ivy), "zed@example.test", "editor")
        .await
        .unwrap();
    set_ivy("viewer").await.unwrap();
    let zed = http(&add_user(&lake, "zed", "zed@example.test").await);
    let outranked = service
        .run(&zed, accept(&issued.code), Mode::Apply, None)
        .await;
    refused(outranked, |error| {
        matches!(error, Error::Conflict(Conflict::InviterOutranked))
    });
    assert_eq!(role_of(&lake, "p1", "zed").await, None);
    assert_eq!(
        stored(&lake, "p1").await,
        ["zed@example.test editor pending"]
    );
    set_ivy("developer").await.unwrap();
    service
        .run(&zed, accept(&issued.code), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(role_of(&lake, "p1", "zed").await.as_deref(), Some("editor"));
}

/// Reissuing an invitation transfers inviter authority to the reissuing actor:
/// if the reissuing actor is later demoted/removed, accepting fails with
/// `InviterOutranked` even if the original creator is still an administrator;
/// conversely, if the original creator is removed and a current administrator
/// reissues the invitation, accepting succeeds.
#[sqlx::test(migrations = false)]
async fn invite_reissue_transfers_inviter_authority_for_acceptance(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service =
        liberty_manage::Service::for_store(&lake.store(), liberty_core::ManagementLimits::DEFAULT)
            .unwrap();
    let alice = add_user(&lake, "alice", "alice@example.test").await;
    let bob = add_user(&lake, "bob", "bob@example.test").await;
    let carol = add_user(&lake, "carol", "carol@example.test").await;
    let zed = http(&add_user(&lake, "zed", "zed@example.test").await);

    for (user, role) in [
        ("alice", "administrator"),
        ("bob", "developer"),
        ("carol", "administrator"),
    ] {
        sqlx::query(
            "INSERT INTO memberships (project_id, user_id, role_name) VALUES ('p1', $1, $2)",
        )
        .bind(user)
        .bind(role)
        .execute(lake.pool())
        .await
        .unwrap();
    }

    // 1. Admin A (alice) creates an editor invite; Developer B (bob) reissues it.
    let issued = invite(&service, &http(&alice), "zed@example.test", "editor")
        .await
        .unwrap();
    let reissue = || invites::Reissue {
        project: "p1".parse().unwrap(),
        invite: issued.invitation.id.clone(),
    };
    let Outcome::Applied(by_bob) = service
        .run(&mcp(&bob), reissue(), Mode::Apply, None)
        .await
        .unwrap()
    else {
        panic!("expected reissued invitation");
    };
    let inviter: (String, Option<String>) =
        sqlx::query_as("SELECT invited_by, invited_by_kind FROM invitations WHERE invite_id = $1")
            .bind(issued.invitation.id.as_str())
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(inviter, ("bob".to_owned(), Some("user".to_owned())));

    // 2. Developer B (bob) is removed while Admin A (alice) remains an admin:
    //    accepting bob's reissued code must fail with InviterOutranked.
    sqlx::query("DELETE FROM memberships WHERE project_id = 'p1' AND user_id = 'bob'")
        .execute(lake.pool())
        .await
        .unwrap();
    let outranked = service
        .run(&zed, accept(&by_bob.code), Mode::Apply, None)
        .await;
    refused(outranked, |error| {
        matches!(error, Error::Conflict(Conflict::InviterOutranked))
    });
    assert_eq!(role_of(&lake, "p1", "zed").await, None);

    // 3. Admin A (alice) is also removed, then Admin C (carol) reissues:
    //    accepting carol's reissued code must succeed.
    sqlx::query("DELETE FROM memberships WHERE project_id = 'p1' AND user_id = 'alice'")
        .execute(lake.pool())
        .await
        .unwrap();
    let Outcome::Applied(by_carol) = service
        .run(&mcp(&carol), reissue(), Mode::Apply, None)
        .await
        .unwrap()
    else {
        panic!("expected reissued invitation");
    };
    let inviter: (String, Option<String>) =
        sqlx::query_as("SELECT invited_by, invited_by_kind FROM invitations WHERE invite_id = $1")
            .bind(issued.invitation.id.as_str())
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(inviter, ("carol".to_owned(), Some("user".to_owned())));
    service
        .run(&zed, accept(&by_carol.code), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(role_of(&lake, "p1", "zed").await.as_deref(), Some("editor"));
}
