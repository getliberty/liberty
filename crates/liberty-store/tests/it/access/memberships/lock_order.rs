//! One lock order for every membership writer (migration 0116): the
//! project first, then the membership. A member command holds its project
//! while it writes the membership; a seeded membership (`Memberships`,
//! `RobotMemberships`) or an accepted invitation that came first waits for
//! it at the project, never holding the membership the command needs, so
//! the two cannot deadlock (before 0116 the access generation trigger took
//! the project only after the membership). An instance bootstrap locks
//! the account only against changes of it, never against the key share an
//! organization member insert takes, so it cannot deadlock with
//! `add_organization_member`. Human review: concurrency.

use std::sync::Arc;

use liberty_core::{OrganizationId, ProjectId, RobotId, UserId};
use liberty_store::{
    InstanceBootstrap, InvitationAcceptance, ManageCatalog, MemberWrite, NewProject, NewRobot,
    NewUser, RobotResourceKind, ScopeGrants, ScopeIssuer, Store, TenantScope,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::fixture;
use crate::gate::{Gate, Lock};

pub(super) fn p1() -> ProjectId {
    "p1".parse().unwrap()
}

/// Project `p1` and the users `ann` (an editor of it) and `bob` (no member).
pub(super) async fn seed(store: &Store) -> (UserId, UserId) {
    let project = NewProject::in_default_organization(p1(), "P1".to_owned());
    store.catalog().upsert_project(&project).await.unwrap();
    let (ann, bob): (UserId, UserId) = ("ann".parse().unwrap(), "bob".parse().unwrap());
    for (id, email) in [(&ann, "ann@example.test"), (&bob, "bob@example.test")] {
        let user = NewUser {
            id,
            email,
            name: id.as_str(),
            password_hash: None,
        };
        store.access().users().create(user).await.unwrap();
    }
    store
        .access()
        .memberships()
        .upsert(&p1(), &ann, "editor")
        .await
        .unwrap();
    (ann, bob)
}

/// A member command's transaction, its backend and its scope, holding
/// `p1` and `user`'s membership of it (`lock_member`, which every member
/// command calls first).
pub(super) async fn command(
    store: &Store,
    issuer: &ScopeIssuer,
    user: &UserId,
) -> (Transaction<'static, Postgres>, i32, TenantScope) {
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    ManageCatalog::lock_member(&mut tx, &scope, &p1(), user)
        .await
        .unwrap();
    (tx, pid, scope)
}

/// Adds `user` to `p1` in the command's transaction and commits it.
async fn add_and_commit(
    mut tx: Transaction<'static, Postgres>,
    scope: &TenantScope,
    user: &UserId,
) {
    let added = ManageCatalog::add_member(&mut tx, scope, (&p1(), user), "viewer").await;
    assert!(
        matches!(added, Ok(MemberWrite::Written)),
        "the command adds the member: {added:?}"
    );
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_seeded_membership_waits_for_a_member_command_at_the_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let (_, bob) = seed(&store).await;
    let issuer = store.manage().scope_issuer().unwrap();
    let (tx, holder, scope) = command(&store, &issuer, &bob).await;
    let seeding = {
        let (store, bob) = (store.clone(), bob.clone());
        tokio::spawn(async move {
            store
                .access()
                .memberships()
                .upsert(&p1(), &bob, "editor")
                .await
        })
    };
    let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || seeding.is_finished()).await;
    assert!(waiter.is_some(), "the seed waits for the command");
    // Before 0116 the seed held bob's new membership here: the command's
    // insert waited for it, and Postgres aborted one of them.
    add_and_commit(tx, &scope, &bob).await;
    let seeded = seeding.await.unwrap().unwrap();
    assert_eq!(seeded.role_name, "editor", "the seed ran after the command");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_accepted_invitation_waits_for_a_member_command_at_the_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let (_, bob) = seed(&store).await;
    let code = [0x1c_u8; 32];
    sqlx::query(
        "INSERT INTO invitations
           (invite_id, project_id, email, role_name, invited_by, code_sha256, expires_at)
         VALUES ('inv-bob', 'p1', 'bob@example.test', 'editor', 'ann', $1, now() + interval '1 hour')",
    )
    .bind(&code[..])
    .execute(&db)
    .await
    .unwrap();
    let issuer = store.manage().scope_issuer().unwrap();
    let (tx, holder, scope) = command(&store, &issuer, &bob).await;
    let accepting = {
        let (store, bob) = (store.clone(), bob.clone());
        tokio::spawn(async move {
            let mut conn = store.manage().begin().await.unwrap();
            let accepted = ManageCatalog::accept_invitation(&mut conn, &bob, &code, true).await;
            conn.commit().await.unwrap();
            accepted
        })
    };
    let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || accepting.is_finished()).await;
    assert!(waiter.is_some(), "the acceptance waits for the command");
    assert!(
        row_is_free(
            &db,
            "SELECT 1 FROM invitations WHERE invite_id = 'inv-bob' FOR UPDATE NOWAIT",
        )
        .await,
        "acceptance waiting at the project must not already hold the invitation row"
    );
    add_and_commit(tx, &scope, &bob).await;
    let accepted = accepting.await.unwrap().unwrap();
    assert_eq!(accepted, InvitationAcceptance::AlreadyMember);
}

/// Whether another transaction can lock `statement`'s row at once: the
/// writer waiting at the project holds no membership yet.
pub(super) async fn row_is_free(db: &PgPool, statement: &'static str) -> bool {
    let mut probe: PgConnection = db.acquire().await.unwrap().detach();
    let mut tx = sqlx::Connection::begin(&mut probe).await.unwrap();
    let locked = sqlx::query(statement).execute(&mut *tx).await;
    tx.rollback().await.unwrap();
    locked.is_ok()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn every_membership_writer_locks_the_project_before_the_membership(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let (ann, _) = seed(&store).await;
    let robot: RobotId = "r-ci".parse().unwrap();
    let new_robot = NewRobot {
        id: &robot,
        label: "ci",
        token_sha256: &[0x2d; 32],
        created_by: "seed",
        expires_at: None,
        managed_by_kind: RobotResourceKind::Project,
        managed_by_id: "p1",
    };
    store.access().robots().create(new_robot).await.unwrap();
    let robots = store.access().robot_memberships();
    robots
        .upsert(&robot, RobotResourceKind::Project, "p1", &["viewer"])
        .await
        .unwrap();
    let ann_row = "SELECT 1 FROM memberships WHERE user_id = 'ann' FOR UPDATE NOWAIT";
    let robot_row = "SELECT 1 FROM robot_memberships WHERE robot_id = 'r-ci' FOR UPDATE NOWAIT";
    let (issuer, bob) = (
        store.manage().scope_issuer().unwrap(),
        "bob".parse().unwrap(),
    );
    for (writer, row) in [(0, ann_row), (1, robot_row), (2, ann_row), (3, robot_row)] {
        let (tx, holder, _) = command(&store, &issuer, &bob).await;
        let (store, ann, robot) = (store.clone(), ann.clone(), robot.clone());
        let write = tokio::spawn(async move {
            let (members, robots) = (
                store.access().memberships(),
                store.access().robot_memberships(),
            );
            let project = RobotResourceKind::Project;
            match writer {
                0 => members
                    .upsert(&p1(), &ann, "viewer")
                    .await
                    .map(drop)
                    .is_ok(),
                1 => robots
                    .upsert(&robot, project, "p1", &["editor"])
                    .await
                    .is_ok(),
                2 => members.remove(&p1(), &ann).await.is_ok(),
                _ => robots.remove(&robot, project, "p1").await.is_ok(),
            }
        });
        let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || write.is_finished()).await;
        assert!(waiter.is_some(), "writer {writer} waits at the project");
        assert!(
            row_is_free(&db, row).await,
            "writer {writer} holds no membership yet"
        );
        tx.commit().await.unwrap();
        assert!(write.await.unwrap(), "writer {writer} then writes");
    }
}

/// An organization member command holds the organization while a bootstrap
/// of the same account waits for it; the command's insert then checks the
/// account's key. Before, the bootstrap held the account `FOR UPDATE`, the
/// insert waited for it, and Postgres aborted one of the two.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_bootstrap_waits_for_an_organization_member_command_without_a_deadlock(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let (_, bob) = seed(&store).await;
    let org: OrganizationId = "default".parse().unwrap();
    let issuer = Arc::new(store.manage().scope_issuer().unwrap());
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let locked = ManageCatalog::lock_organization_member(&mut tx, &scope, &org, &bob).await;
    assert_eq!(locked.unwrap(), None, "bob is no member yet");
    let bootstrap = {
        let (store, issuer, org, bob) =
            (store.clone(), Arc::clone(&issuer), org.clone(), bob.clone());
        tokio::spawn(async move {
            let mut tx = store.manage().begin().await.unwrap();
            let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
                .await
                .unwrap();
            let place = (&bob, &org, "administrator");
            let done = ManageCatalog::bootstrap_instance(&mut tx, &scope, place, "test").await;
            tx.commit().await.unwrap();
            done
        })
    };
    let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || bootstrap.is_finished()).await;
    assert!(waiter.is_some(), "the bootstrap waits for the command");
    let added = ManageCatalog::add_organization_member(&mut tx, &scope, (&org, &bob), "member");
    assert!(matches!(added.await, Ok(MemberWrite::Written)));
    tx.commit().await.unwrap();
    let done = bootstrap.await.unwrap().expect("no deadlock");
    assert_eq!(
        done,
        InstanceBootstrap::Done {
            granted: true,
            previous_role: Some("member".to_owned()),
        }
    );
}
