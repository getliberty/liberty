//! The credential cache's own counts (`liberty.cache.*`, name
//! `credential`): a cached answer, found or refused, is a hit; a lookup
//! that reads the table a miss; an entry dropped at its time to live an
//! eviction. Read through `Authenticator::credential_cache`, as the server
//! does.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_auth::{Authenticator, TokenAuthenticator};
use liberty_core::telemetry::CacheTally;

use super::{TOKEN, Table, bearer, leak, limits, project};

#[tokio::test]
async fn hits_misses_and_expiries_are_counted() {
    let ttl = Duration::from_secs(5);
    let table = leak(Table::default());
    table.insert(TOKEN, "pa", "editor");
    let start = Instant::now();
    let now = Arc::new(Mutex::new(start));
    let clock = Arc::clone(&now);
    let auth: Arc<dyn Authenticator> = Arc::new(
        TokenAuthenticator::new(table, &limits(ttl)).with_clock(move || *clock.lock().unwrap()),
    );
    let pa = project("pa");
    for _ in 0..3 {
        auth.authenticate(Some(&pa), &bearer(TOKEN)).await.unwrap();
        let unknown = auth.authenticate(Some(&pa), &bearer("unknown-token")).await;
        assert!(unknown.is_err());
    }
    assert_eq!(table.finds(), 2);
    assert_eq!(
        auth.credential_cache(),
        CacheTally {
            hits: 4,
            misses: 2,
            evictions: 0
        }
    );
    *now.lock().unwrap() = start + ttl;
    auth.authenticate(Some(&pa), &bearer(TOKEN)).await.unwrap();
    assert_eq!(
        auth.credential_cache(),
        CacheTally {
            hits: 4,
            misses: 3,
            evictions: 1
        },
        "the expired found entry is dropped when the new one is kept"
    );
}
