//! Instance administrator tests (`public.instance_admins`, `0024_access.sql`).

use liberty_core::{RobotId, UserId};
use liberty_store::{AccessError, NewRobot, NewUser, PrincipalKind, RobotResourceKind};
mod invitations;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::pg_sha256;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn instance_admin_grant_and_revoke(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let digest = pg_sha256(&raw, "root-robot-secret").await;
    let store = fixture::store(pool, &connect);
    let admins = store.access().instance_admins();

    assert!(!admins.any_exists().await.unwrap());
    assert_eq!(admins.list().await.unwrap(), []);

    // Granting admin to a non-existent user or robot is refused by the BEFORE
    // INSERT trigger (prevents pre-grant / resurrection escalation).
    assert!(matches!(
        admins
            .grant(PrincipalKind::User, "ghost-user", "bootstrap")
            .await,
        Err(AccessError::UserNotFound(_))
    ));
    assert!(matches!(
        admins
            .grant(PrincipalKind::Robot, "ghost-robot", "bootstrap")
            .await,
        Err(AccessError::RobotNotFound(_))
    ));

    let user_id: UserId = "alice".parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &user_id,
            email: "alice@example.test",
            name: "Alice",
            password_hash: None,
        })
        .await
        .unwrap();

    let robot_id: RobotId = "rob-root".parse().unwrap();
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot_id,
            label: "Bootstrap Admin",
            token_sha256: &digest,
            created_by: "local-cli",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: "default",
        })
        .await
        .unwrap();

    let first_grant = admins
        .grant(PrincipalKind::User, user_id.as_str(), "bootstrap")
        .await
        .unwrap();
    // Re-granting is idempotent and preserves original grantor + timestamp.
    let second_grant = admins
        .grant(PrincipalKind::User, user_id.as_str(), "other")
        .await
        .unwrap();
    assert_eq!(first_grant, second_grant);

    admins
        .grant(PrincipalKind::Robot, robot_id.as_str(), "bootstrap")
        .await
        .unwrap();

    assert!(admins.any_exists().await.unwrap());
    assert!(
        admins
            .is_admin(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    assert!(
        admins
            .is_admin(PrincipalKind::Robot, robot_id.as_str())
            .await
            .unwrap()
    );
    assert!(!admins.is_admin(PrincipalKind::User, "bob").await.unwrap());
    assert_eq!(admins.list().await.unwrap().len(), 2);

    // Reflected in single-query principal membership resolution.
    assert!(
        store
            .access()
            .resolve_user_memberships(&user_id)
            .await
            .unwrap()
            .is_instance_admin
    );
    assert!(
        store
            .access()
            .resolve_robot_memberships(&robot_id)
            .await
            .unwrap()
            .is_instance_admin
    );

    // Revoking user admin leaves robot admin intact.
    assert!(
        admins
            .revoke(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    assert!(
        !admins
            .revoke(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    assert!(
        !admins
            .is_admin(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    assert!(
        !store
            .access()
            .resolve_user_memberships(&user_id)
            .await
            .unwrap()
            .is_instance_admin
    );

    // Deleting the robot cascades cleanup of its `instance_admins` row.
    assert!(store.access().robots().delete(&robot_id).await.unwrap());
    assert!(!admins.any_exists().await.unwrap());

    // Re-grant user admin and verify deleting the user cleans up `instance_admins`.
    admins
        .grant(PrincipalKind::User, user_id.as_str(), "bootstrap")
        .await
        .unwrap();
    assert!(
        admins
            .is_admin(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    sqlx::query("DELETE FROM public.users WHERE user_id = $1")
        .bind(user_id.as_str())
        .execute(&raw)
        .await
        .unwrap();
    assert!(
        !admins
            .is_admin(PrincipalKind::User, user_id.as_str())
            .await
            .unwrap()
    );
    assert!(!admins.any_exists().await.unwrap());
}
