//! Invitation storage tests (`public.invitations`, `0024_access.sql`):
//! SHA-256-only code storage, case-insensitive active uniqueness, tenant
//! scoping, revocation, reissue, expiry, single-use acceptance, and
//! [`Invitations::pending_counts`](liberty_store::Invitations::pending_counts).

use std::num::NonZeroU8;
use std::time::Duration;

use liberty_core::{InviteId, OrganizationId, ProjectId, UserId};
use liberty_store::{
    AuditActorKind, InvitationAcceptance, InvitationDraft, InvitationIssue, ManageCatalog, NewUser,
    ScopeGrants, ScopeIssuer, Store, StoreError, TenantScope,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::support::pg_sha256;
use crate::fixture;

const ONE_HOUR: Duration = Duration::from_secs(3600);

async fn seed_world(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) -> (Store, PgPool, ScopeIssuer, ProjectId, ProjectId) {
    let store = fixture::store(pool_opts, &connect);
    let pool = PgPool::connect_with(connect).await.unwrap();
    let issuer = store.manage().scope_issuer().unwrap();
    let org: OrganizationId = "default".parse().unwrap();
    let (mut tx, all) = instance_scope(&issuer, &store).await;
    let p1 = ManageCatalog::create_project(&mut tx, &all, &fixture::draft(&org, "P1"))
        .await
        .unwrap()
        .id;
    let p2 = ManageCatalog::create_project(&mut tx, &all, &fixture::draft(&org, "P2"))
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    (store, pool, issuer, p1, p2)
}

async fn seed_user(store: &Store, id: &str, email: &str, name: &str) -> UserId {
    let user: UserId = id.parse().unwrap();
    let new = NewUser {
        id: &user,
        email,
        name,
        password_hash: None,
    };
    store.access().users().create(new).await.unwrap();
    user
}

async fn instance_scope(
    issuer: &ScopeIssuer,
    store: &Store,
) -> (Transaction<'static, Postgres>, TenantScope) {
    let mut tx = store.manage().begin().await.unwrap();
    let all = ManageCatalog::resolve_scope(issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    (tx, all)
}

async fn issue(
    conn: &mut PgConnection,
    scope: &TenantScope,
    (id, project, email, role_name): (&str, &ProjectId, &str, &str),
    digest: &[u8; 32],
) -> InvitationIssue {
    let id: InviteId = id.parse().unwrap();
    let draft = InvitationDraft {
        id: &id,
        project,
        email,
        role_name,
        invited_by: (AuditActorKind::User, "admin-1"),
        code_sha256: digest,
        valid_for: ONE_HOUR,
    };
    ManageCatalog::issue_invitation(conn, scope, draft)
        .await
        .unwrap()
}

async fn accept(
    conn: &mut PgConnection,
    user: &UserId,
    digest: &[u8; 32],
    email_must_match: bool,
) -> InvitationAcceptance {
    ManageCatalog::accept_invitation(conn, user, digest, email_must_match)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn invitations_store_only_sha256_and_enforce_active_uniqueness(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, issuer, p1, p2) = seed_world(pool_opts, connect).await;
    let code_a = "invite-secret-code-a-0123456789abcdefghijklmnopqrstuvwxyz0123456";
    let digest_a = pg_sha256(&pool, code_a).await;
    let digest_b = pg_sha256(&pool, "invite-secret-code-b").await;
    let digest_p2 = pg_sha256(&pool, "invite-secret-code-p2").await;

    let (mut tx, all) = instance_scope(&issuer, &store).await;
    let InvitationIssue::Issued(created) = issue(
        &mut tx,
        &all,
        ("inv-1", &p1, "Alice@Example.Test", "editor"),
        &digest_a,
    )
    .await
    else {
        panic!("expected invitation to issue");
    };
    assert_eq!(created.id.as_str(), "inv-1");
    assert_eq!(created.email, "Alice@Example.Test");
    assert_eq!(
        issue(
            &mut tx,
            &all,
            ("inv-2", &p1, "alice@example.test", "viewer"),
            &digest_b
        )
        .await,
        InvitationIssue::PendingExists
    );
    assert_eq!(
        issue(
            &mut tx,
            &all,
            ("inv-2", &p1, "other@example.test", "unknown"),
            &digest_b
        )
        .await,
        InvitationIssue::RoleNotFound
    );
    let p2_issue = issue(
        &mut tx,
        &all,
        ("inv-p2", &p2, "alice@example.test", "viewer"),
        &digest_p2,
    )
    .await;
    assert!(matches!(p2_issue, InvitationIssue::Issued(_)));
    tx.commit().await.unwrap();

    // Database persists only the 32-byte SHA-256 digest, never plaintext code.
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT code_sha256 FROM public.invitations WHERE invite_id = 'inv-1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored.as_slice(), &digest_a[..]);
    assert_ne!(stored.as_slice(), code_a.as_bytes());

    let pending = store
        .access()
        .invitations()
        .pending_counts(&[p1.clone(), p2.clone()])
        .await
        .unwrap();
    assert_eq!((pending.of(&p1), pending.of(&p2)), (1, 1));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn invitations_revoke_enforces_scope_and_frees_active_slot(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, issuer, p1, p2) = seed_world(pool_opts, connect).await;
    let alice = seed_user(&store, "alice", "alice@example.test", "Alice").await;
    let inv1: InviteId = "inv-1".parse().unwrap();
    let digest_a = pg_sha256(&pool, "invite-secret-code-a").await;
    let digest_b = pg_sha256(&pool, "invite-secret-code-b").await;

    let (mut tx, all) = instance_scope(&issuer, &store).await;
    issue(
        &mut tx,
        &all,
        ("inv-1", &p1, "alice@example.test", "editor"),
        &digest_a,
    )
    .await;
    let grants = ScopeGrants {
        instance: false,
        organizations: vec![],
        projects: vec![p2.clone()],
    };
    let p2_only = ManageCatalog::resolve_scope(&issuer, &mut tx, &grants)
        .await
        .unwrap();
    let out_of_scope = ManageCatalog::revoke_invitation(&mut tx, &p2_only, &p1, &inv1).await;
    assert!(matches!(out_of_scope, Err(StoreError::ProjectNotFound)));
    let cross_project = ManageCatalog::revoke_invitation(&mut tx, &all, &p2, &inv1)
        .await
        .unwrap();
    assert!(!cross_project, "cross-project revoke must refuse");
    assert!(
        ManageCatalog::revoke_invitation(&mut tx, &all, &p1, &inv1)
            .await
            .unwrap()
    );
    assert_eq!(
        accept(&mut tx, &alice, &digest_a, true).await,
        InvitationAcceptance::NoInvitation
    );

    let reissued = issue(
        &mut tx,
        &all,
        ("inv-2", &p1, "alice@example.test", "administrator"),
        &digest_b,
    )
    .await;
    assert!(matches!(reissued, InvitationIssue::Issued(_)));
    let page = ManageCatalog::invitation_page(&mut tx, &all, &p1, None, NonZeroU8::MAX)
        .await
        .unwrap();
    assert_eq!(page.len(), 2);
    tx.commit().await.unwrap();

    let pending = store
        .access()
        .invitations()
        .pending_counts(std::slice::from_ref(&p1))
        .await
        .unwrap();
    assert_eq!(pending.of(&p1), 1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn invitations_accept_enforces_expiry_email_and_single_use(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, issuer, p1, _) = seed_world(pool_opts, connect).await;
    let alice = seed_user(&store, "alice", "alice@example.test", "Alice").await;
    let bob = seed_user(&store, "bob", "bob@example.test", "Bob").await;
    let inv: InviteId = "inv-1".parse().unwrap();
    let digest_a = pg_sha256(&pool, "invite-secret-code-a").await;
    let digest_c = pg_sha256(&pool, "invite-secret-code-c").await;

    let (mut tx, all) = instance_scope(&issuer, &store).await;
    issue(
        &mut tx,
        &all,
        ("inv-1", &p1, "Alice@Example.Test", "administrator"),
        &digest_a,
    )
    .await;
    sqlx::query("UPDATE public.invitations SET expires_at = now() - interval '1 second' WHERE invite_id = 'inv-1'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        accept(&mut tx, &alice, &digest_a, true).await,
        InvitationAcceptance::NoInvitation
    );

    let actor = (AuditActorKind::User, "admin-2");
    let reissued =
        ManageCatalog::reissue_invitation(&mut tx, &all, (&p1, &inv), actor, &digest_c, ONE_HOUR)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(reissued.invited_by, "admin-2");
    assert_eq!(
        accept(&mut tx, &alice, &digest_a, true).await,
        InvitationAcceptance::NoInvitation
    );
    assert_eq!(
        accept(&mut tx, &bob, &digest_c, true).await,
        InvitationAcceptance::NoInvitation
    );
    let InvitationAcceptance::Accepted(accepted) = accept(&mut tx, &alice, &digest_c, true).await
    else {
        panic!("active invite must accept once");
    };
    assert!(accepted.accepted_at.is_some());
    assert_eq!(
        accept(&mut tx, &bob, &digest_c, false).await,
        InvitationAcceptance::NoInvitation
    );
    tx.commit().await.unwrap();

    let members = store
        .access()
        .memberships()
        .list_for_project(&p1)
        .await
        .unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].user, alice);
    assert_eq!(members[0].role_name, "administrator");
}
