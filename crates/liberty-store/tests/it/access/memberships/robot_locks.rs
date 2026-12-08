//! Rotating or deleting a robot takes the one lock order of membership
//! writers (migration 0119): the robot's projects first, then the robot and
//! its memberships. A member command holding the project makes a rotation
//! or a delete wait at the project, holding neither the robot nor its
//! membership (before 0119 a delete held both and then waited for the
//! project in the access generation trigger; a rotation did not move the
//! generation at all). Human review: concurrency.

use std::sync::Arc;

use liberty_core::RobotId;
use liberty_store::{ManageCatalog, NewRobot, RobotResourceKind, ScopeGrants, ScopeIssuer, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lock_order::{command, p1, row_is_free, seed};
use crate::fixture;
use crate::gate::{Gate, Lock};

/// The robots of the four writers, each an editor of `p1`, and the probes
/// that lock each one's row and membership row at once (or fail).
const ROBOTS: [(&str, &str, &str); 4] = [
    (
        "r-0",
        "SELECT 1 FROM robots WHERE robot_id = 'r-0' FOR UPDATE NOWAIT",
        "SELECT 1 FROM robot_memberships WHERE robot_id = 'r-0' FOR UPDATE NOWAIT",
    ),
    (
        "r-1",
        "SELECT 1 FROM robots WHERE robot_id = 'r-1' FOR UPDATE NOWAIT",
        "SELECT 1 FROM robot_memberships WHERE robot_id = 'r-1' FOR UPDATE NOWAIT",
    ),
    (
        "r-2",
        "SELECT 1 FROM robots WHERE robot_id = 'r-2' FOR UPDATE NOWAIT",
        "SELECT 1 FROM robot_memberships WHERE robot_id = 'r-2' FOR UPDATE NOWAIT",
    ),
    (
        "r-3",
        "SELECT 1 FROM robots WHERE robot_id = 'r-3' FOR UPDATE NOWAIT",
        "SELECT 1 FROM robot_memberships WHERE robot_id = 'r-3' FOR UPDATE NOWAIT",
    ),
];

/// Creates robot `id` managed by `p1`, an editor of it.
async fn robot(store: &Store, id: &RobotId, digest: u8) {
    let new = NewRobot {
        id,
        label: id.as_str(),
        token_sha256: &[digest; 32],
        created_by: "seed",
        expires_at: None,
        managed_by_kind: RobotResourceKind::Project,
        managed_by_id: "p1",
    };
    store.access().robots().create(new).await.unwrap();
    store
        .access()
        .robot_memberships()
        .upsert(id, RobotResourceKind::Project, "p1", &["editor"])
        .await
        .unwrap();
}

/// Runs writer `which` on robot `id`: whether it wrote.
async fn write(store: Store, issuer: Arc<ScopeIssuer>, which: usize, id: RobotId) -> bool {
    let robots = store.access().robots();
    match which {
        0 => robots.rotate_digest(&id, &[0xa0; 32]).await.unwrap(),
        3 => robots.delete(&id).await.unwrap(),
        _ => {
            let mut tx = store.manage().begin().await.unwrap();
            let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
                .await
                .unwrap();
            let done = if which == 1 {
                let rotated = ManageCatalog::rotate_robot(&mut tx, &scope, &id, &[0xa1; 32]);
                rotated.await.unwrap().is_some()
            } else {
                let locked = ManageCatalog::lock_robot(&mut tx, &scope, &p1(), &id).await;
                locked.unwrap().is_some()
                    && ManageCatalog::delete_robot(&mut tx, &scope, &p1(), &id)
                        .await
                        .unwrap()
            };
            tx.commit().await.unwrap();
            done
        }
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn robot_rotation_and_deletion_lock_the_project_before_the_robot(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let (_, bob) = seed(&store).await;
    for (digest, (id, _, _)) in (0x30_u8..).zip(ROBOTS) {
        robot(&store, &id.parse().unwrap(), digest).await;
    }
    let issuer = Arc::new(store.manage().scope_issuer().unwrap());
    for (which, (id, robot_row, membership_row)) in ROBOTS.into_iter().enumerate() {
        let (tx, holder, _) = command(&store, &issuer, &bob).await;
        let writer = tokio::spawn(write(
            store.clone(),
            Arc::clone(&issuer),
            which,
            id.parse().unwrap(),
        ));
        let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || writer.is_finished()).await;
        assert!(waiter.is_some(), "writer {which} waits at the project");
        assert!(
            row_is_free(&db, robot_row).await,
            "writer {which} holds no robot yet"
        );
        assert!(
            row_is_free(&db, membership_row).await,
            "writer {which} holds no robot membership yet"
        );
        tx.commit().await.unwrap();
        assert!(writer.await.unwrap(), "writer {which} then writes");
    }
}
