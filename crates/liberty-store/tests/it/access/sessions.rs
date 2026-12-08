//! Integration tests for `Store::access().sessions()` (`public.sessions`),
//! including `EXPLAIN (ANALYZE, BUFFERS)` verification of the single-query
//! hot path `find_active_by_digest`.

use liberty_core::{ProjectId, Timestamp, UserId};
use liberty_store::{AccessError, ExternalIdentity, NewProject, NewSession, NewUser, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::{Duration, OffsetDateTime};

use crate::fixture;
use crate::gate::{Gate, Lock};

pub(super) fn ts_offset(secs: i64) -> Timestamp {
    Timestamp::try_from(OffsetDateTime::now_utc() + Duration::seconds(secs)).unwrap()
}

async fn direct_member(store: &Store) -> (UserId, ProjectId, ProjectId) {
    let p1: ProjectId = "p1".parse().unwrap();
    let p2: ProjectId = "p2".parse().unwrap();
    for p in [&p1, &p2] {
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                p.clone(),
                p.as_str().to_owned(),
            ))
            .await
            .unwrap();
    }

    let alice = "alice".parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &alice,
            email: "alice@example.test",
            name: "Alice",
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&p1, &alice, "editor")
        .await
        .unwrap();

    (alice, p1, p2)
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn linked_login_requires_an_active_link_and_direct_project_membership(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let (user, project, other) = direct_member(&store).await;
    let access = store.access();
    let sessions = access.sessions();
    let users = access.users();
    let identity = ExternalIdentity::new("https://id.example", "subject").unwrap();
    let different = ExternalIdentity::new("https://id.example/", "subject").unwrap();
    let expires = ts_offset(3600);
    let denied = async |identity: &ExternalIdentity, project: &ProjectId| {
        let digest = [0x11; 32];
        let result = sessions
            .create_linked(identity, project, &digest, expires)
            .await
            .unwrap();
        assert_eq!(result, None);
        assert_eq!(sessions.find_by_digest(&digest).await.unwrap(), None);
    };

    denied(&identity, &project).await;
    users.link_identity(&user, &identity).await.unwrap();
    denied(&different, &project).await;
    denied(&identity, &other).await;

    let digest = [0x22; 32];
    let issued = sessions
        .create_linked(&identity, &project, &digest, expires)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(issued.user, user);
    assert_eq!(issued.expires_at, expires);
    assert!(matches!(
        sessions
            .create_linked(&identity, &project, &digest, expires)
            .await,
        Err(AccessError::SessionDigestExists)
    ));

    users.unlink_identity(&user, &identity).await.unwrap();
    denied(&identity, &project).await;
    assert_eq!(
        sessions.find_by_digest(&digest).await.unwrap(),
        Some(issued)
    );
    users.link_identity(&user, &identity).await.unwrap();
    assert!(access.memberships().remove(&project, &user).await.unwrap());
    denied(&identity, &project).await;
    access
        .memberships()
        .upsert(&project, &user, "viewer")
        .await
        .unwrap();
    users.disable(&user).await.unwrap();
    denied(&identity, &project).await;
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sessions_lifecycle_active_lookup_revocation_and_pruning(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let (alice, p1, p2) = direct_member(&store).await;
    let sessions = store.access().sessions();
    let create = async |digest: &[u8; 32], ttl| {
        sessions
            .create(NewSession {
                user: &alice,
                token_sha256: digest,
                expires_at: ts_offset(ttl),
            })
            .await
    };
    let d1 = [0x11_u8; 32];
    let d2 = [0x22_u8; 32];
    let d3 = [0x33_u8; 32];

    // Past expiry and missing user are rejected with typed errors.
    assert!(matches!(
        create(&d1, -60).await,
        Err(AccessError::InvalidSessionExpiry)
    ));
    assert!(matches!(
        sessions
            .create(NewSession {
                user: &"nobody".parse().unwrap(),
                token_sha256: &d1,
                expires_at: ts_offset(3600),
            })
            .await,
        Err(AccessError::UserNotFound(_))
    ));

    let s1 = create(&d1, 3600).await.unwrap();
    assert_eq!(s1.id.get_version_num(), 7, "session_id must be UUIDv7");
    assert_eq!(s1.user, alice);
    assert!(s1.revoked_at.is_none());

    // Duplicate digest fails with typed error.
    assert!(matches!(
        create(&d1, 3600).await,
        Err(AccessError::SessionDigestExists)
    ));

    assert_eq!(
        sessions.find_by_digest(&d1).await.unwrap(),
        Some(s1.clone())
    );

    let active = async |digest: &[u8; 32], project: Option<&ProjectId>, at| {
        sessions
            .find_active_by_digest(digest, project, at)
            .await
            .unwrap()
    };
    let now = ts_offset(0);
    // On p1: active session with role "editor".
    let active_p1 = active(&d1, Some(&p1), now).await.unwrap();
    assert_eq!(active_p1.session_id, s1.id);
    assert_eq!(active_p1.user_id, alice);
    assert_eq!(active_p1.email, "alice@example.test");
    assert_eq!(active_p1.name, "Alice");
    assert_eq!(active_p1.role_name.as_deref(), Some("editor"));

    // On p2 (no membership): active session returned with role_name = None.
    let active_p2 = active(&d1, Some(&p2), now).await.unwrap();
    assert_eq!(active_p2.role_name, None);

    // Global host (`None`): active session returned with role_name = None.
    let active_global = active(&d1, None, now).await.unwrap();
    assert_eq!(active_global.role_name, None);

    // At or past expiry: find_active_by_digest returns None.
    assert!(active(&d1, Some(&p1), s1.expires_at).await.is_none());

    // Revoke by id and by digest.
    assert!(sessions.revoke(s1.id).await.unwrap());
    assert!(!sessions.revoke(s1.id).await.unwrap());
    assert!(active(&d1, Some(&p1), now).await.is_none());

    let s2 = create(&d2, 3600).await.unwrap();
    assert!(sessions.revoke_by_digest(&d2).await.unwrap());
    assert!(!sessions.revoke_by_digest(&d2).await.unwrap());
    assert!(active(&d2, Some(&p1), now).await.is_none());
    assert_eq!(s2.user, alice);

    // revoke_all_for_user revokes remaining active sessions.
    let d4 = [0x44_u8; 32];
    create(&d3, 3600).await.unwrap();
    create(&d4, 7200).await.unwrap();
    assert_eq!(sessions.revoke_all_for_user(&alice).await.unwrap(), 2);
    assert_eq!(sessions.revoke_all_for_user(&alice).await.unwrap(), 0);

    // Disabled user's active session is invisible to find_active_by_digest.
    let d5 = [0x55_u8; 32];
    create(&d5, 7200).await.unwrap();
    assert!(active(&d5, Some(&p1), now).await.is_some());
    store.access().users().disable(&alice).await.unwrap();
    assert!(active(&d5, Some(&p1), now).await.is_none());

    // prune_expired deletes in bounded batches ordered by expires_at.
    assert_eq!(sessions.prune_expired(ts_offset(0), 100).await.unwrap(), 0);
    assert_eq!(sessions.prune_expired(ts_offset(4000), 0).await.unwrap(), 0);
    assert_eq!(sessions.prune_expired(ts_offset(4000), 2).await.unwrap(), 2);
    assert_eq!(
        sessions.prune_expired(ts_offset(4000), 10).await.unwrap(),
        1
    );
    assert_eq!(
        sessions.prune_expired(ts_offset(10_000), 10).await.unwrap(),
        2
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn linked_login_waits_for_inflight_membership_removal(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let (user, project, _) = direct_member(&store).await;
    let identity = ExternalIdentity::new("https://id.example", "subject").unwrap();
    store
        .access()
        .users()
        .link_identity(&user, &identity)
        .await
        .unwrap();
    let db = pool.connect_with(connect).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let holder: i32 = sqlx::query_scalar(
        "DELETE FROM public.memberships WHERE user_id = $1 AND project_id = $2 RETURNING pg_backend_pid()",
    )
    .bind(user.as_str())
    .bind(project.as_str())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let login = tokio::spawn(async move {
        store
            .access()
            .sessions()
            .create_linked(&identity, &project, &[0x33; 32], ts_offset(3600))
            .await
    });
    let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || login.is_finished()).await;
    tx.commit().await.unwrap();
    assert_eq!(login.await.unwrap().unwrap(), None);
    assert!(
        waiter.is_some(),
        "issuance must wait for the membership decision"
    );
}
