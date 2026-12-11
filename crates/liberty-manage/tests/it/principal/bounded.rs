//! [`PrincipalResolver::authenticate`] reads credentials behind auth's
//! lookup bounds (`liberty_auth::BoundedLookups`): a flood of unknown
//! tokens cannot cause unbounded database round trips (audit row
//! `manage/principal-resolver-uncached`). Human review: auth.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Waker};

use futures_util::future::{BoxFuture, ready};
use liberty_auth::{Credentials, token_sha256};
use liberty_core::{AuthLimits, Timestamp};
use liberty_manage::{
    CredentialSource, MembershipSource, Memberships, Presented, Principal, PrincipalResolver,
    ResolveError,
};
use liberty_store::StoreError;

use crate::fake::robot;

const KNOWN: &str = "known-robot-token-0123456789abcdefghijklmnopqrstuvwxyz0123456";

/// Knows one token; reads of any other hang when `hang` is set.
struct CountingCredentials {
    reads: AtomicUsize,
    hang: bool,
}

impl CredentialSource for CountingCredentials {
    fn authenticate_digest<'a>(
        &'a self,
        sha256: &'a [u8; 32],
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<Option<Presented>, StoreError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.hang {
            return Box::pin(pending());
        }
        let found = (*sha256 == token_sha256(KNOWN)).then(|| robot("rob-known").into());
        Box::pin(ready(Ok(found)))
    }
}

struct NoMemberships;

impl MembershipSource for NoMemberships {
    fn memberships<'a>(
        &'a self,
        _principal: &'a Principal,
    ) -> BoxFuture<'a, liberty_manage::Result<Memberships>> {
        Box::pin(ready(Ok(Memberships::default())))
    }
}

fn resolver(hang: bool) -> (PrincipalResolver, Arc<CountingCredentials>) {
    let credentials = Arc::new(CountingCredentials {
        reads: AtomicUsize::new(0),
        hang,
    });
    let resolver = PrincipalResolver::new(
        Arc::clone(&credentials) as Arc<dyn CredentialSource>,
        Arc::new(NoMemberships),
        &AuthLimits::DEFAULT,
    );
    (resolver, credentials)
}

fn bearer(token: &str) -> Credentials {
    Credentials::Bearer(token.to_owned())
}

#[tokio::test]
async fn a_flood_of_one_unknown_token_reads_credentials_once() {
    let (resolver, credentials) = resolver(false);
    for _ in 0..1_000 {
        let refused = resolver.authenticate(&bearer("unknown-token")).await;
        assert!(matches!(refused, Err(ResolveError::Unauthenticated)));
    }
    assert_eq!(credentials.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_known_token_is_read_on_every_call() {
    let (resolver, credentials) = resolver(false);
    for _ in 0..3 {
        let caller = resolver.authenticate(&bearer(KNOWN)).await.unwrap();
        assert_eq!(caller.principal(), &robot("rob-known"));
    }
    assert_eq!(
        credentials.reads.load(Ordering::SeqCst),
        3,
        "revocation is never stale"
    );
}

#[tokio::test]
async fn reads_beyond_the_lookup_bound_are_busy_and_never_reach_the_store() {
    let (resolver, credentials) = resolver(true);
    let bound = AuthLimits::DEFAULT.token_lookups;
    let mut context = Context::from_waker(Waker::noop());
    let tokens: Vec<Credentials> = (0..bound)
        .map(|n| bearer(&format!("hanging-{n}")))
        .collect();
    let mut running: Vec<_> = tokens
        .iter()
        .map(|token| Box::pin(resolver.authenticate(token)))
        .collect();
    for lookup in &mut running {
        assert!(lookup.as_mut().poll(&mut context).is_pending());
    }
    let busy = resolver.authenticate(&bearer("one-more")).await;
    assert!(matches!(busy, Err(ResolveError::Busy)), "{busy:?}");
    assert_eq!(credentials.reads.load(Ordering::SeqCst), bound);
}
