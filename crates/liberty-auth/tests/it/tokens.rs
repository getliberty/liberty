//! `TokenAuthenticator` over an in-memory token table: project binding,
//! the dev token, the lookup cache and `last_used_at`. The same rules over
//! the real table and HTTP hosts: api `tests/it/control/access/tokens.rs`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_auth::{
    AuthError, Authenticator, Credentials, DevToken, DevTokenAuthenticator, Identity, Role,
    TOKEN_USER_PREFIX, TokenAuthenticator, User, token_sha256,
};
use liberty_core::{AuthLimits, ProjectId, Timestamp};
use liberty_store::StoreError;

pub(super) const TOKEN: &str = "project-token-of-p1-0123456789abcdef";
pub(super) const DEV_TOKEN: &str = "dev-token-0123456789abcdefghijklmnop";

mod memory;

pub(crate) use memory::Table;

fn project(id: &str) -> ProjectId {
    id.parse().unwrap()
}

pub(super) fn bearer(token: &str) -> Credentials {
    Credentials::Bearer(token.to_owned())
}

pub(super) fn leak(table: Table) -> &'static Table {
    Box::leak(Box::new(table))
}

fn limits(ttl: Duration) -> AuthLimits {
    AuthLimits {
        token_cache_ttl: ttl,
        ..AuthLimits::DEFAULT
    }
}

fn refused(outcome: &Result<Identity, AuthError>) -> bool {
    matches!(outcome, Err(AuthError::SessionNotFound))
}

#[tokio::test]
async fn token_of_project_a_is_401_on_project_b_host() {
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let own = auth
        .authenticate(Some(&project("pa")), &bearer(TOKEN))
        .await;
    let own = own.unwrap();
    assert_eq!(own.role, Role::Editor);
    // Token users are namespaced: never a dev user's id.
    let user = own.user.unwrap();
    let id = user.id();
    assert!(id.starts_with(TOKEN_USER_PREFIX), "{id}");
    let other = auth
        .authenticate(Some(&project("pb")), &bearer(TOKEN))
        .await;
    assert!(refused(&other), "{other:?}");
}

#[tokio::test]
async fn token_on_global_host_needs_matching_project_header() {
    let table = leak(Table::with(TOKEN, "pa", "viewer"));
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    // The global host without `X-Sanity-Project-ID` resolves to no
    // project: refused without a lookup.
    let bare = auth.authenticate(None, &bearer(TOKEN)).await;
    assert!(refused(&bare), "{bare:?}");
    assert_eq!(table.finds(), 0);
    let header = auth
        .authenticate(Some(&project("pa")), &bearer(TOKEN))
        .await;
    assert!(header.unwrap().is_authenticated());
}

#[tokio::test]
async fn dev_token_is_bound_to_dev_project_only() {
    let table = leak(Table::default());
    let dev = DevTokenAuthenticator::new(
        &DevToken::new(DEV_TOKEN.to_owned()).unwrap(),
        User::dev("u-dev", "Dev", "dev@example.test", "test"),
        BTreeSet::from([project("dev")]),
    );
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT).with_dev_token(dev);
    let own = auth
        .authenticate(Some(&project("dev")), &bearer(DEV_TOKEN))
        .await;
    assert_eq!(own.unwrap().role, Role::Administrator);
    let other = auth
        .authenticate(Some(&project("p2")), &bearer(DEV_TOKEN))
        .await;
    assert!(refused(&other), "{other:?}");
    // The dev token is answered in memory: never looked up in the table.
    assert_eq!(table.finds(), 0);
}

#[tokio::test]
async fn revoked_token_stops_working_within_cache_ttl() {
    let ttl = Duration::from_secs(5);
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let start = Instant::now();
    let now = Arc::new(Mutex::new(start));
    let clock = Arc::clone(&now);
    let auth =
        TokenAuthenticator::new(table, &limits(ttl)).with_clock(move || *clock.lock().unwrap());
    let pa = project("pa");
    assert!(auth.authenticate(Some(&pa), &bearer(TOKEN)).await.is_ok());
    table.revoke_all();
    // Within the time to live the cached lookup still answers.
    *now.lock().unwrap() = start + ttl.saturating_sub(Duration::from_millis(1));
    assert!(auth.authenticate(Some(&pa), &bearer(TOKEN)).await.is_ok());
    *now.lock().unwrap() = start + ttl;
    let after = auth.authenticate(Some(&pa), &bearer(TOKEN)).await;
    assert!(refused(&after), "{after:?}");
}

#[tokio::test]
async fn lookups_are_cached_found_and_not_found() {
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(table, &limits(Duration::from_mins(1)));
    let pa = project("pa");
    for _ in 0..3 {
        assert!(auth.authenticate(Some(&pa), &bearer(TOKEN)).await.is_ok());
        let unknown = auth.authenticate(Some(&pa), &bearer("unknown-token")).await;
        assert!(refused(&unknown));
    }
    assert_eq!(table.finds(), 2, "one lookup per digest within the TTL");
    // A token created after a miss is refused until the miss expires.
    table.insert("unknown-token", "pa", "viewer");
    let still = auth.authenticate(Some(&pa), &bearer("unknown-token")).await;
    assert!(refused(&still));
}

#[tokio::test]
async fn last_used_is_written_once_per_flush_for_all_used_tokens() {
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    for _ in 0..5 {
        auth.authenticate(Some(&project("pa")), &bearer(TOKEN))
            .await
            .unwrap();
    }
    assert_eq!(auth.flush_last_used().await.unwrap(), 1);
    assert_eq!(table.touched.lock().unwrap().len(), 1);
    assert_eq!(auth.flush_last_used().await.unwrap(), 0);
}

#[tokio::test]
async fn an_unknown_stored_role_is_a_lookup_error_not_a_refusal() {
    let table = leak(Table::with(TOKEN, "pa", "bad.role"));
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let outcome = auth
        .authenticate(Some(&project("pa")), &bearer(TOKEN))
        .await;
    assert!(
        matches!(
            outcome,
            Err(AuthError::Lookup(StoreError::InvalidStoredValue { .. }))
        ),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn anonymous_needs_no_lookup() {
    let table = leak(Table::default());
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let anonymous = auth
        .authenticate(Some(&project("pa")), &Credentials::Anonymous)
        .await;
    assert_eq!(anonymous.unwrap(), Identity::anonymous());
    assert_eq!(table.finds(), 0);
}

/// A log shows what the authenticator reads tokens from, never a cached
/// digest or identity.
#[test]
fn debug_names_the_source_and_hides_the_cache() {
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let source = std::any::type_name_of_val(&table);
    let shown = format!("{auth:?}");
    assert!(!shown.contains(&format!("{:?}", token_sha256(TOKEN))));
    let expected =
        format!("TokenAuthenticator {{ source: {source:?}, dev_configured: false, .. }}");
    assert_eq!(shown, expected);
}

#[tokio::test]
async fn expired_robot_is_401() {
    let t0 = Timestamp::from_micros(10_000_000).unwrap();
    let exp = Timestamp::from_micros(20_000_000).unwrap();
    let table = leak(Table::default());
    table.insert_with_expiry(TOKEN, "pa", "editor", Some(exp));
    let wall = Arc::new(Mutex::new(t0));
    let clock = Arc::clone(&wall);
    let auth = TokenAuthenticator::new(table, &limits(Duration::from_mins(5)))
        .with_wall_clock(move || *clock.lock().unwrap());
    let pa = project("pa");
    let ok = auth.authenticate(Some(&pa), &bearer(TOKEN)).await.unwrap();
    assert_eq!((ok.role, table.finds()), (Role::Editor, 1));
    *wall.lock().unwrap() = exp;
    assert!(refused(&auth.authenticate(Some(&pa), &bearer(TOKEN)).await));
    table.insert_with_expiry("expired-tok", "pa", "viewer", Some(t0));
    let cold = auth.authenticate(Some(&pa), &bearer("expired-tok")).await;
    assert!(refused(&cold));
}

#[tokio::test]
async fn expires_in_counts_down_to_the_robot_expiry_by_the_wall_clock() {
    let at = |micros| Timestamp::from_micros(micros).unwrap();
    let table = leak(Table::default());
    table.insert_with_expiry(TOKEN, "pa", "editor", Some(at(20_000_000)));
    table.insert("never-expiring-token", "pa", "viewer");
    let wall = Arc::new(Mutex::new(at(10_000_000)));
    let clock = Arc::clone(&wall);
    let auth = TokenAuthenticator::new(table, &limits(Duration::from_mins(5)))
        .with_wall_clock(move || *clock.lock().unwrap());
    let pa = project("pa");
    let cold = auth.expires_in(Some(&pa), &bearer(TOKEN)).await.unwrap();
    assert_eq!(cold, Some(Duration::from_secs(10)));
    *wall.lock().unwrap() = at(15_000_000);
    let cached = auth.expires_in(Some(&pa), &bearer(TOKEN)).await.unwrap();
    assert_eq!((cached, table.finds()), (Some(Duration::from_secs(5)), 1));
    let never = bearer("never-expiring-token");
    assert_eq!(auth.expires_in(Some(&pa), &never).await.unwrap(), None);
    *wall.lock().unwrap() = at(20_000_000);
    let expired = auth.expires_in(Some(&pa), &bearer(TOKEN)).await;
    assert!(
        matches!(expired, Err(AuthError::SessionNotFound)),
        "{expired:?}"
    );
}

#[tokio::test]
async fn invalidate_evicts_cached_robot_immediately() {
    let table = leak(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(table, &limits(Duration::from_mins(5)));
    let pa = project("pa");
    assert!(auth.authenticate(Some(&pa), &bearer(TOKEN)).await.is_ok());
    table.revoke_all();
    assert!(auth.authenticate(Some(&pa), &bearer(TOKEN)).await.is_ok());
    auth.invalidate(&token_sha256(TOKEN));
    assert!(refused(&auth.authenticate(Some(&pa), &bearer(TOKEN)).await));
}

mod cold_lookup;
mod stats;
