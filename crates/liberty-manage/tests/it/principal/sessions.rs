//! MCP callers are authenticated again on every call (a connection's token
//! per tool call, an HTTP caller per request) and the resolver caches only
//! refusals, so a revoked session is refused on the very next call, with
//! no access revalidation to wait for (decision
//! 2026-12-17-session-revocation).
//! Human review: auth (revocation).

use liberty_auth::{Credentials, token_sha256};
use liberty_core::{AuthLimits, Timestamp, UserId};
use liberty_manage::{PrincipalResolver, ResolveError};
use liberty_store::{NewSession, NewUser, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::OPTIONS;

/// Creates user `id` signed in with session `token`.
async fn signed_in(store: &Store, id: &str, token: &str) -> UserId {
    let user: UserId = id.parse().unwrap();
    let email = format!("{id}@example.test");
    let access = store.access();
    let new = NewUser {
        id: &user,
        email: &email,
        name: id,
        password_hash: None,
    };
    access.users().create(new).await.unwrap();
    let session = NewSession {
        user: &user,
        token_sha256: &token_sha256(token),
        expires_at: Timestamp::from_micros(4_000_000_000_000_000).unwrap(),
    };
    access.sessions().create(session).await.unwrap();
    user
}

#[sqlx::test(migrations = false)]
async fn mcp_refuses_a_revoked_session_on_its_next_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = Store::from_pool(pool.connect_lazy_with(connect), OPTIONS).unwrap();
    store.migrate().await.unwrap();
    let ann = "ann-mcp-session-token-0123456789abcdefghijklmnopqrstuvwxyz0123456";
    let bob = "bob-mcp-session-token-0123456789abcdefghijklmnopqrstuvwxyz0123456";
    signed_in(&store, "ann", ann).await;
    let bob_id = signed_in(&store, "bob", bob).await;
    let now = Timestamp::from_micros(2_000_000_000_000_000).unwrap();
    let resolver = PrincipalResolver::for_store(store.clone(), &AuthLimits::DEFAULT)
        .with_wall_clock(move || now);
    let call = async |token: &str| {
        resolver
            .resolve(&Credentials::Bearer(token.to_owned()))
            .await
    };
    call(ann).await.unwrap();
    call(bob).await.unwrap();

    let sessions = store.access().sessions();
    assert!(sessions.revoke_by_digest(&token_sha256(ann)).await.unwrap());
    assert_eq!(sessions.revoke_all_for_user(&bob_id).await.unwrap(), 1);
    for token in [ann, bob] {
        let refused = call(token).await;
        assert!(
            matches!(refused, Err(ResolveError::Unauthenticated)),
            "{refused:?}"
        );
    }
}
