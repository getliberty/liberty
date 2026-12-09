//! Fail closed on passes that stop, not only on passes that fail: a cached
//! credential is served only while a pass succeeded within two periods
//! plus the pass budget; a pass that outlives its budget fails; a failed
//! pass tells every listener to check its access again.

use std::sync::atomic::Ordering;
use std::time::Duration;

use liberty_core::AuthLimits;

use super::table::{Table, p};
use crate::generations::trust::Trust;
use crate::generations::{AccessChange, AccessGenerations, SessionOf};
use crate::identity::Identity;

/// A trust window of a few milliseconds: two 2 ms periods and a 2 ms pass.
fn brief() -> AuthLimits {
    AuthLimits {
        access_revalidate: Duration::from_millis(2),
        access_pass_budget: Duration::from_millis(2),
        ..AuthLimits::DEFAULT
    }
}

/// Far longer than [`brief`]'s window and any pass of these tests.
const PAST_THE_BOUND: Duration = Duration::from_millis(50);
/// Long enough for a listener that was told to wake up.
const QUIET: Duration = Duration::from_millis(200);

#[test]
fn trust_ends_exactly_at_the_end_of_its_window_and_at_once_on_a_lapse() {
    let trust = Trust::new(Duration::from_nanos(10));
    trust.renew(100);
    assert!(trust.holds_at(109));
    assert!(!trust.holds_at(110));
    trust.lapse();
    assert!(!trust.holds_at(0));
}

#[tokio::test]
async fn cached_credentials_stop_being_served_when_no_pass_succeeds_within_the_bound() {
    let table = Table::with(&["p1"]);
    let generations = AccessGenerations::new(table.clone(), &brief());
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    let ann = SessionOf {
        id: uuid::Uuid::from_u128(1),
        user: "ann".parse().unwrap(),
    };
    let live = generations.follow_session(&ann, generations.sweep());
    // No pass runs (the source never answers, the worker is gone).
    table.hanging.store(true, Ordering::SeqCst);
    tokio::time::sleep(PAST_THE_BOUND).await;
    assert!(!generations.is_current(&p("p1"), stamp));
    assert!(!generations.is_live(&live));
}

#[tokio::test]
async fn a_pass_that_outlives_its_budget_fails_and_tells_listeners() {
    let table = Table::with(&["p1"]);
    let generations = AccessGenerations::new(table.clone(), &brief());
    let mut changes = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    table.hanging.store(true, Ordering::SeqCst);
    let pass = tokio::time::timeout(QUIET, generations.revalidate()).await;
    assert!(matches!(pass, Ok(Err(_))), "the pass fails at its budget");
    let told = tokio::time::timeout(QUIET, changes.changed()).await;
    assert_eq!(told.ok(), Some(AccessChange::Moved), "re-authorize");
}

#[tokio::test]
async fn a_failed_pass_tells_every_listener_to_check_its_access() {
    let table = Table::with(&["p1", "p2"]);
    let generations = AccessGenerations::new(table.clone(), &AuthLimits::DEFAULT);
    let mut first = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    let mut second = generations
        .follow(&p("p2"), &Identity::anonymous())
        .await
        .unwrap();
    table.failing.store(true, Ordering::SeqCst);
    assert!(generations.revalidate().await.is_err());
    for changes in [&mut first, &mut second] {
        let told = tokio::time::timeout(QUIET, changes.changed()).await;
        assert_eq!(told.ok(), Some(AccessChange::Moved));
    }
}
