//! The bound on token-table lookups running at once: past
//! `AuthLimits::token_lookups` a lookup is `AuthError::Busy` (503), never
//! an allow and never a 401, and it does not reach the table.

use std::future::{Future, pending};
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_auth::{AuthError, Authenticator, Credentials, TokenAuthenticator, TokenSource};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp};
use liberty_store::{StoreError, StoredToken};

/// A token table that never answers, as a stalled database would not.
#[derive(Debug, Default)]
struct Stalled {
    finds: AtomicUsize,
}

impl TokenSource for &'static Stalled {
    fn find(
        &self,
        _digest: &[u8; 32],
        _project: &ProjectId,
        _now: Timestamp,
    ) -> impl Future<Output = Result<Option<StoredToken>, StoreError>> + Send {
        self.finds.fetch_add(1, Ordering::SeqCst);
        pending()
    }

    fn touch(&self, _ids: &[RobotId]) -> impl Future<Output = Result<(), StoreError>> + Send {
        pending()
    }
}

#[tokio::test]
async fn a_full_lookup_bound_is_busy_and_never_reaches_the_table() {
    let table: &'static Stalled = Box::leak(Box::default());
    let limits = AuthLimits {
        token_lookups: 1,
        ..AuthLimits::DEFAULT
    };
    let auth: &'static TokenAuthenticator<&'static Stalled> =
        Box::leak(Box::new(TokenAuthenticator::new(table, &limits)));
    let project: &'static ProjectId = Box::leak(Box::new("p1".parse().unwrap()));
    let first = tokio::spawn(async move {
        let credentials = Credentials::Bearer("a-token-that-stalls-0123456789abcdef".into());
        auth.authenticate(Some(project), &credentials).await
    });
    // Bounded: a first lookup that never reaches the table (refused by the
    // bound, or answered without it) fails here instead of hanging.
    let reached = async {
        while table.finds.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), reached)
        .await
        .expect("the first lookup reaches the table within the bound");
    let second = Credentials::Bearer("another-token-0123456789abcdefghijkl".into());
    // Without the bound this lookup would stall on the table too.
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        auth.authenticate(Some(project), &second),
    )
    .await
    .expect("a full bound answers at once");
    assert!(matches!(outcome, Err(AuthError::Busy)), "{outcome:?}");
    assert_eq!(table.finds.load(Ordering::SeqCst), 1);
    first.abort();
}
