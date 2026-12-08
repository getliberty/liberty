//! Operator-provisioned issuer and subject links.

use liberty_core::UserId;
use liberty_store::{AccessError, ExternalIdentity, NewUser, Users};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::uid;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn external_identity_has_one_explicit_active_owner(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let users = store.access().users();
    let a = uid("user-a");
    let b = uid("user-b");
    let identity = ExternalIdentity::new("https://id.example", "A@example.test").unwrap();
    assert!(matches!(
        users.link_identity(&a, &identity).await,
        Err(AccessError::UserNotFound(_))
    ));
    for (id, email) in [(&a, "A@example.test"), (&b, "b@example.test")] {
        users
            .create(NewUser {
                id,
                email,
                name: "Member",
                password_hash: None,
            })
            .await
            .unwrap();
    }
    assert_eq!(users.active_by_identity(&identity).await.unwrap(), None);
    let (owner, other) = race_link(users, &identity, &a, &b).await;
    users.link_identity(owner, &identity).await.unwrap();
    let different = ExternalIdentity::new("https://id.example", "a@example.test").unwrap();
    assert!(matches!(
        users.link_identity(owner, &different).await,
        Err(AccessError::IdentityConflict)
    ));
    assert_eq!(users.active_by_identity(&different).await.unwrap(), None);
    let second = ExternalIdentity::new("https://id.example/", "A@example.test").unwrap();
    assert_eq!(users.active_by_identity(&second).await.unwrap(), None);
    users.link_identity(owner, &second).await.unwrap();
    assert!(matches!(
        users.unlink_identity(other, &identity).await,
        Err(AccessError::IdentityNotFound)
    ));
    assert_eq!(
        users.active_by_identity(&identity).await.unwrap().as_ref(),
        Some(owner)
    );
    users.unlink_identity(owner, &identity).await.unwrap();
    assert_eq!(users.active_by_identity(&identity).await.unwrap(), None);
    assert_eq!(
        users.active_by_identity(&second).await.unwrap().as_ref(),
        Some(owner)
    );
    users.disable(owner).await.unwrap();
    assert_eq!(users.active_by_identity(&second).await.unwrap(), None);
    assert!(matches!(
        users.link_identity(owner, &identity).await,
        Err(AccessError::UserNotFound(_))
    ));
    users.unlink_identity(owner, &second).await.unwrap();
}

async fn race_link<'a>(
    users: Users<'_>,
    identity: &ExternalIdentity,
    a: &'a UserId,
    b: &'a UserId,
) -> (&'a UserId, &'a UserId) {
    let pair = tokio::join!(
        users.link_identity(a, identity),
        users.link_identity(b, identity)
    );
    match pair {
        (Ok(()), Err(AccessError::IdentityConflict)) => (a, b),
        (Err(AccessError::IdentityConflict), Ok(())) => (b, a),
        result => panic!("expected exactly one owner: {result:?}"),
    }
}
