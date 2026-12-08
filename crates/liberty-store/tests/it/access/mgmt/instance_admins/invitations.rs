//! Capability lifecycle, rollback and concurrency for human admin grants.
use crate::fixture;
use liberty_core::UserId;
use liberty_store::{
    AdminInviteAccount, AdminInviteDraft, ManageCatalog, NewUser, PrincipalKind, ScopeGrants,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::time::Duration;

struct InvitationCase {
    store: liberty_store::Store,
    scope: liberty_store::TenantScope,
    actor: UserId,
    target: UserId,
}

impl InvitationCase {
    async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        let store = fixture::store(pool, connect);
        let scope = ManageCatalog::instance_scope(
            &store.manage().scope_issuer().unwrap(),
            &ScopeGrants::instance(),
        );
        let actor: UserId = "grantor".parse().unwrap();
        store
            .access()
            .users()
            .create(NewUser {
                id: &actor,
                email: "grantor@example.test",
                name: "Operator",
                password_hash: None,
            })
            .await
            .unwrap();
        store
            .access()
            .instance_admins()
            .grant(PrincipalKind::User, actor.as_str(), "operator")
            .await
            .unwrap();
        Self {
            store,
            scope,
            actor,
            target: "recipient".parse().unwrap(),
        }
    }

    fn account(&self) -> NewUser<'_> {
        NewUser {
            id: &self.target,
            email: "Recipient@example.test",
            name: "Recipient",
            password_hash: Some("password-hash"),
        }
    }

    async fn issue(&self, n: u8, valid_for: Duration) {
        let mut tx = self.store.manage().begin().await.unwrap();
        let draft = AdminInviteDraft {
            id: &format!("invite-{n}").parse().unwrap(),
            email: "recipient@example.test",
            invited_by: &self.actor,
            code_sha256: &[n; 32],
            valid_for,
        };
        ManageCatalog::issue_admin_invite(&mut tx, &self.scope, draft)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn accept(&self, n: u8, account: AdminInviteAccount<'_>) -> bool {
        let mut tx = self.store.manage().begin().await.unwrap();
        let grant = ManageCatalog::accept_admin_invite(&mut tx, &[n; 32], account)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        grant.is_some()
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn admin_invite_registration_spends_only_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let case = InvitationCase::new(pool, &connect).await;
    let new = AdminInviteAccount::New(case.account());
    let ttl = Duration::from_secs(60);
    case.issue(1, Duration::ZERO).await;
    assert!(!case.accept(1, new).await);
    case.issue(2, ttl).await;
    case.issue(3, ttl).await;
    assert!(!case.accept(2, new).await);
    let mut tx = case.store.manage().begin().await.unwrap();
    assert!(
        ManageCatalog::accept_admin_invite(&mut tx, &[3; 32], new)
            .await
            .unwrap()
            .is_some()
    );
    tx.rollback().await.unwrap();
    assert!(
        case.store
            .access()
            .users()
            .find_by_id(&case.target)
            .await
            .unwrap()
            .is_none()
    );
    let (a, b) = tokio::join!(case.accept(3, new), case.accept(3, new));
    assert_ne!(a, b);
    let mut tx = case.store.manage().begin().await.unwrap();
    assert!(
        ManageCatalog::pending_admin_invite(&mut tx, &[3; 32])
            .await
            .unwrap()
            .is_none()
    );
    let name = ManageCatalog::rename_user(&mut tx, &case.scope, &case.target, "New name")
        .await
        .unwrap();
    assert_eq!(name.as_deref(), Some(case.account().name));
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn admin_invite_is_bound_to_both_accounts(pool: PgPoolOptions, connect: PgConnectOptions) {
    let case = InvitationCase::new(pool, &connect).await;
    let access = case.store.access();
    access.users().create(case.account()).await.unwrap();
    let ttl = Duration::from_secs(60);
    let target = AdminInviteAccount::Existing(&case.target, None);
    case.issue(1, ttl).await;
    assert!(
        !case
            .accept(1, AdminInviteAccount::Existing(&case.actor, None))
            .await
    );
    assert!(
        !case
            .accept(1, AdminInviteAccount::New(case.account()))
            .await
    );
    let admins = access.instance_admins();
    admins
        .revoke(PrincipalKind::User, case.actor.as_str())
        .await
        .unwrap();
    admins
        .grant(PrincipalKind::User, case.actor.as_str(), "operator")
        .await
        .unwrap();
    assert!(!case.accept(1, target).await);
    case.issue(2, ttl).await;
    admins
        .grant(PrincipalKind::User, case.target.as_str(), "operator")
        .await
        .unwrap();
    assert!(!case.accept(2, target).await);
    admins
        .revoke(PrincipalKind::User, case.target.as_str())
        .await
        .unwrap();
    assert!(!case.accept(2, target).await);
    case.issue(3, ttl).await;
    assert!(case.accept(3, target).await);
    assert!(!case.accept(3, target).await);
    assert!(
        admins
            .is_admin(PrincipalKind::User, case.target.as_str())
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn admin_invite_cancel_and_revoke_ambient_sessions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let case = InvitationCase::new(pool, &connect).await;
    let access = case.store.access();
    access.users().create(case.account()).await.unwrap();
    let ttl = Duration::from_secs(60);
    case.issue(1, ttl).await;
    let mut tx = case.store.manage().begin().await.unwrap();
    let email = case.account().email;
    let canceled = ManageCatalog::cancel_admin_invite(&mut tx, &case.scope, email, &case.actor)
        .await
        .unwrap();
    assert_eq!(canceled.unwrap().as_str(), "invite-1");
    tx.commit().await.unwrap();
    let sessions = access.sessions();
    let mut keep = None;
    for n in 1..=2 {
        let session = sessions
            .create(liberty_store::NewSession {
                user: &case.target,
                token_sha256: &[n; 32],
                expires_at: crate::access::sessions::ts_offset(900),
            })
            .await
            .unwrap();
        keep = Some(session.id);
    }
    let target = AdminInviteAccount::Existing(&case.target, keep);
    assert!(!case.accept(1, target).await);
    case.issue(2, ttl).await;
    assert!(case.accept(2, target).await);
    for n in 1..=2 {
        let session = sessions.find_by_digest(&[n; 32]).await.unwrap().unwrap();
        assert_eq!(session.revoked_at.is_none(), Some(session.id) == keep);
    }
}
