//! Followed projects: stamps, revalidation, failure, listeners, pruning.

use std::sync::atomic::Ordering;
use std::time::Duration;

use liberty_core::AuthLimits;
use liberty_store::AccessGeneration;

use super::table::{Table, p, view};
use crate::generations::{AccessChange, AccessGenerations, SessionOf};
use crate::identity::Identity;

#[tokio::test]
async fn a_stamp_stays_current_until_the_project_generation_moves() {
    let table = Table::with(&["p1", "p2"]);
    let generations = view(&table);
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    let other = generations.stamp(&p("p2")).await.unwrap();
    assert!(generations.is_current(&p("p1"), stamp));
    generations.revalidate().await.unwrap();
    assert!(generations.is_current(&p("p1"), stamp), "nothing moved");

    table.set("p1", 1);
    assert!(
        generations.is_current(&p("p1"), stamp),
        "not seen before the next revalidation"
    );
    let found = generations.revalidate().await.unwrap();
    assert_eq!((found.followed, found.moved), (2, 1));
    assert!(!generations.is_current(&p("p1"), stamp));
    assert!(
        generations.is_current(&p("p2"), other),
        "other projects keep"
    );
    let fresh = generations.stamp(&p("p1")).await.unwrap();
    assert!(generations.is_current(&p("p1"), fresh));
}

#[tokio::test]
async fn hits_read_nothing_and_a_project_is_read_once_when_first_stamped() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    assert_eq!(table.reads(), 1);
    for _ in 0..1000 {
        assert!(generations.is_current(&p("p1"), stamp));
    }
    generations.stamp(&p("p1")).await.unwrap();
    assert_eq!(table.reads(), 1, "a followed project is not read again");
    generations.revalidate().await.unwrap();
    assert_eq!(table.reads(), 2, "one statement per revalidation");
}

#[tokio::test]
async fn a_failed_revalidation_fails_closed_until_one_succeeds() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    table.failing.store(true, Ordering::SeqCst);
    assert!(generations.revalidate().await.is_err());
    assert!(!generations.is_current(&p("p1"), stamp));
    table.failing.store(false, Ordering::SeqCst);
    generations.revalidate().await.unwrap();
    assert!(generations.is_current(&p("p1"), stamp));
}

#[tokio::test]
async fn unknown_or_unfollowable_projects_are_never_current() {
    let table = Table::with(&["p1", "p2"]);
    let limits = AuthLimits {
        access_projects: 1,
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(table.clone(), &limits);
    assert_eq!(generations.stamp(&p("nope")).await.unwrap(), None);
    assert!(generations.stamp(&p("p1")).await.unwrap().is_some());
    assert_eq!(generations.stamp(&p("p2")).await.unwrap(), None, "bound");
    assert!(!generations.is_current(&p("p2"), None));
    let stale = Some(AccessGeneration::new(0));
    assert!(!generations.is_current(&p("p2"), stale), "not followed");
}

#[tokio::test]
async fn listeners_hear_moves_and_the_end_of_a_deleted_project() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    let mut changes = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    table.set("p1", 3);
    generations.revalidate().await.unwrap();
    assert_eq!(changes.changed().await, AccessChange::Moved);
    table.delete("p1");
    let found = generations.revalidate().await.unwrap();
    assert_eq!(found.dropped, 1);
    assert_eq!(changes.changed().await, AccessChange::Unfollowed);
    let mut missing = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    assert_eq!(missing.changed().await, AccessChange::Unfollowed);
}

/// A listener checks its access as soon as it starts, so a move between
/// its authentication and its subscription is not missed; then it waits.
#[tokio::test]
async fn check_now_answers_at_once_and_then_waits_for_a_move() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    let mut changes = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    let quiet = Duration::from_millis(20);
    let waited = tokio::time::timeout(quiet, changes.changed()).await;
    assert!(waited.is_err(), "nothing moved yet");
    changes.check_now();
    let now = tokio::time::timeout(quiet, changes.changed()).await;
    assert_eq!(now.ok(), Some(AccessChange::Moved));
    let again = tokio::time::timeout(quiet, changes.changed()).await;
    assert!(again.is_err(), "checked once");
}

#[test]
fn the_period_is_the_configured_revalidation_interval() {
    let limits = AuthLimits {
        access_revalidate: Duration::from_millis(250),
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(Table::with(&[]), &limits);
    assert_eq!(generations.period(), Duration::from_millis(250));
    let zero = AuthLimits {
        access_revalidate: Duration::ZERO,
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(Table::with(&[]), &zero);
    assert_eq!(
        generations.period(),
        Duration::from_millis(1),
        "never a busy loop"
    );
}

#[tokio::test]
async fn idle_projects_are_dropped_but_listened_ones_stay() {
    let table = Table::with(&["p1", "p2"]);
    let limits = AuthLimits {
        token_cache_ttl: Duration::from_secs(1),
        access_revalidate: Duration::from_millis(500),
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(table.clone(), &limits);
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    let _listening = generations
        .follow(&p("p2"), &Identity::anonymous())
        .await
        .unwrap();
    // Unused for longer than the cache's time to live: three periods.
    for _ in 0..3 {
        assert_eq!(generations.revalidate().await.unwrap().dropped, 0);
    }
    assert_eq!(generations.revalidate().await.unwrap().dropped, 1);
    assert!(!generations.is_current(&p("p1"), stamp));
    assert_eq!(generations.revalidate().await.unwrap().followed, 1);
}

#[tokio::test]
async fn projects_in_use_stay_followed() {
    let table = Table::with(&["p1"]);
    let limits = AuthLimits {
        token_cache_ttl: Duration::from_secs(1),
        access_revalidate: Duration::from_millis(500),
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(table.clone(), &limits);
    let stamp = generations.stamp(&p("p1")).await.unwrap();
    // Each cache hit marks the project used, well past the idle window.
    for _ in 0..8 {
        assert!(generations.is_current(&p("p1"), stamp));
        let pass = generations.revalidate().await.unwrap();
        assert_eq!((pass.followed, pass.dropped), (1, 0));
    }
}

#[tokio::test]
async fn debug_shows_the_followed_counts_and_period() {
    let table = Table::with(&["p1", "p2"]);
    let generations = view(&table);
    for project in ["p1", "p2"] {
        generations.stamp(&p(project)).await.unwrap();
    }
    for id in 1..=3 {
        let session = SessionOf {
            id: uuid::Uuid::from_u128(id),
            user: "ann".parse().unwrap(),
        };
        generations.follow_session(&session, generations.sweep());
    }
    assert_eq!(
        format!("{generations:?}"),
        "AccessGenerations { projects: 2, sessions: 3, period: 500ms, .. }"
    );
}

#[tokio::test]
async fn a_listener_of_a_followed_project_reads_nothing() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    generations.stamp(&p("p1")).await.unwrap();
    assert_eq!(table.reads(), 1);
    generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    assert_eq!(table.reads(), 1, "the followed generation is shared");
}
