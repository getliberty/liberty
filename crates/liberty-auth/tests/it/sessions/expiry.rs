//! How long a session still proves its identity (`Authenticator::expires_in`):
//! the time to its `expires_at` by the wall clock, cold and cached, and a
//! refusal once it has passed. An open listener ends at that instant.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use liberty_auth::{AuthError, Authenticator, SessionAuthenticator, SessionToken};
use liberty_core::AuthLimits;

use super::{MemSessions, bearer, project, row_for, ts};

#[tokio::test]
async fn expires_in_counts_down_to_the_session_expiry_by_the_wall_clock() {
    let token = SessionToken::generate();
    let table: &'static MemSessions = Box::leak(Box::new(MemSessions::default()));
    table.insert(row_for(&token, "alice", ts(5_000), vec![("p1", "editor")]));
    let wall = Arc::new(Mutex::new(ts(2_000)));
    let clock = Arc::clone(&wall);
    let auth = SessionAuthenticator::new(table, &AuthLimits::DEFAULT)
        .with_wall_clock(move || *clock.lock().unwrap());
    let (p1, alice) = (project("p1"), bearer(token.expose()));
    let cold = auth.expires_in(Some(&p1), &alice).await.unwrap();
    assert_eq!(cold, Some(Duration::from_mins(50)));
    *wall.lock().unwrap() = ts(4_000);
    let cached = auth.expires_in(Some(&p1), &alice).await.unwrap();
    assert_eq!(
        (cached, table.lookups()),
        (Some(Duration::from_secs(1_000)), 1)
    );
    *wall.lock().unwrap() = ts(5_000);
    let expired = auth.expires_in(Some(&p1), &alice).await;
    assert!(
        matches!(expired, Err(AuthError::SessionNotFound)),
        "{expired:?}"
    );
}
