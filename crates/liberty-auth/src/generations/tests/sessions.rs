//! Followed sessions: live until a revalidation finds them ended, read
//! once per pass for all of them, confirmed before a read that raced a
//! pass is served, pinned and told for their users' listeners.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use liberty_core::{AuthLimits, UserId};
use liberty_store::AccessGeneration;
use uuid::Uuid;

use super::table::{Table, p, view};
use crate::generations::projects::Projects;
use crate::generations::{AccessChange, AccessGenerations, SessionOf};
use crate::identity::Identity;

fn session(id: u128, user: &str) -> SessionOf {
    SessionOf {
        id: Uuid::from_u128(id),
        user: user.parse().unwrap(),
    }
}

fn end(table: &Table, session: &SessionOf) {
    table.ended.lock().unwrap().insert(session.id);
}

fn signed_in(user: &str) -> Identity {
    let user: UserId = user.parse().unwrap();
    Identity::for_user(&user, "Ann".to_owned(), "ann@example.com".to_owned(), None).unwrap()
}

/// Limits whose cache time to live spans three revalidation periods.
fn short_lived(sessions: usize) -> AuthLimits {
    AuthLimits {
        token_cache_ttl: Duration::from_secs(1),
        access_revalidate: Duration::from_millis(500),
        token_cache_entries: sessions,
        ..AuthLimits::DEFAULT
    }
}

#[tokio::test]
async fn a_session_is_live_until_a_revalidation_finds_it_ended() {
    let table = Table::with(&[]);
    let generations = view(&table);
    let ann = session(1, "ann");
    let live = generations.follow_session(&ann, generations.sweep());
    assert!(generations.is_live(&live));
    let pass = generations.revalidate().await.unwrap();
    assert_eq!(pass.ended, 0);
    assert!(generations.is_live(&live), "still authenticating");

    end(&table, &ann);
    assert!(generations.is_live(&live), "not seen before a revalidation");
    assert_eq!(generations.revalidate().await.unwrap().ended, 1);
    assert!(!generations.is_live(&live), "never served again");
    assert_eq!(
        generations.revalidate().await.unwrap().ended,
        0,
        "no longer followed"
    );
}

#[tokio::test]
async fn one_statement_reads_every_followed_session_and_none_when_none_are() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    generations.revalidate().await.unwrap();
    assert_eq!(
        table.session_reads.load(Ordering::SeqCst),
        0,
        "nothing followed"
    );
    let live: Vec<_> = (0..10)
        .map(|id| generations.follow_session(&session(id, "ann"), generations.sweep()))
        .collect();
    let again = generations.follow_session(&session(3, "ann"), generations.sweep());
    assert!(Arc::ptr_eq(&live[3], &again), "one standing per session");
    for _ in 0..100 {
        assert!(live.iter().all(|live| generations.is_live(live)));
    }
    assert_eq!(
        table.session_reads.load(Ordering::SeqCst),
        0,
        "hits read nothing"
    );
    generations.revalidate().await.unwrap();
    assert_eq!(table.session_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_revalidation_serves_no_session_until_one_succeeds() {
    let table = Table::with(&[]);
    let generations = view(&table);
    let live = generations.follow_session(&session(1, "ann"), generations.sweep());
    table.failing.store(true, Ordering::SeqCst);
    assert!(generations.revalidate().await.is_err());
    assert!(!generations.is_live(&live));
    table.failing.store(false, Ordering::SeqCst);
    generations.revalidate().await.unwrap();
    assert!(generations.is_live(&live));
}

/// A session read before a revalidation started and followed after it
/// listed the followed sessions was not checked by that pass: it waits
/// for the next one.
#[tokio::test]
async fn a_read_that_raced_a_revalidation_waits_for_the_next_one() {
    let table = Table::with(&[]);
    let generations = view(&table);
    let ann = session(1, "ann");
    let read_sweep = generations.sweep();
    generations.revalidate().await.unwrap();
    let live = generations.follow_session(&ann, read_sweep);
    assert!(!generations.is_live(&live), "unconfirmed");
    generations.revalidate().await.unwrap();
    assert!(generations.is_live(&live), "confirmed by the next pass");

    let bob = session(2, "bob");
    let read_sweep = generations.sweep();
    generations.revalidate().await.unwrap();
    let live = generations.follow_session(&bob, read_sweep);
    end(&table, &bob);
    generations.revalidate().await.unwrap();
    assert!(!generations.is_live(&live), "ended before it was confirmed");
}

/// The same rule for a project generation read across a revalidation.
#[test]
fn a_project_read_that_raced_a_revalidation_waits_for_the_next_one() {
    let projects = Projects::new(10);
    let sweeps = AtomicU64::new(1);
    let (generation, _) = projects.insert(&p("p1"), AccessGeneration::new(0), 0, &sweeps);
    assert!(!projects.is_current(&p("p1"), generation, 1), "unconfirmed");
    let (listed, _) = projects.prune(2, 10);
    let stored = HashMap::from([(p("p1"), AccessGeneration::new(0))]);
    projects.apply(listed, &stored, 2);
    assert!(projects.is_current(&p("p1"), generation, 2), "confirmed");
    sweeps.store(2, Ordering::SeqCst);
    projects.insert(&p("p2"), AccessGeneration::new(0), 2, &sweeps);
    assert!(
        projects.is_current(&p("p2"), AccessGeneration::new(0), 2),
        "no race"
    );
    // A pass that confirms a followed project does not confirm a read
    // of it that began before that pass: only the next one does.
    let (listed, _) = projects.prune(3, 10);
    projects.insert(&p("p1"), AccessGeneration::new(0), 2, &AtomicU64::new(3));
    projects.apply(listed, &stored, 3);
    assert!(!projects.is_current(&p("p1"), generation, 3), "overtaken");
    let (listed, _) = projects.prune(4, 10);
    projects.apply(listed, &stored, 4);
    assert!(projects.is_current(&p("p1"), generation, 4), "confirmed");
}

/// The same for a session already followed: the pass that confirmed it
/// may have read it before the overtaken read's revocation committed.
#[tokio::test]
async fn a_followed_session_read_again_across_a_revalidation_waits_too() {
    let table = Table::with(&[]);
    let generations = view(&table);
    let ann = session(1, "ann");
    let live = generations.follow_session(&ann, generations.sweep());
    let read_sweep = generations.sweep();
    generations.revalidate().await.unwrap();
    assert!(generations.is_live(&live));
    let again = generations.follow_session(&ann, read_sweep);
    assert!(!generations.is_live(&again), "overtaken");
    generations.revalidate().await.unwrap();
    assert!(generations.is_live(&again), "confirmed by the next pass");
}

#[tokio::test]
async fn idle_sessions_are_dropped_but_listened_users_stay_followed() {
    let table = Table::with(&["p1"]);
    let generations = AccessGenerations::new(table.clone(), &short_lived(10));
    let idle = generations.follow_session(&session(1, "ann"), generations.sweep());
    let listened = generations.follow_session(&session(2, "bob"), generations.sweep());
    let listening = generations
        .follow(&p("p1"), &signed_in("bob"))
        .await
        .unwrap();
    for _ in 0..4 {
        generations.revalidate().await.unwrap();
    }
    assert!(!generations.is_live(&idle), "dropped: read again");
    assert!(generations.is_live(&listened), "its user listens");
    drop(listening);
    for _ in 0..4 {
        generations.revalidate().await.unwrap();
    }
    assert!(
        !generations.is_live(&listened),
        "no longer listened: dropped"
    );
}

#[tokio::test]
async fn sessions_in_use_stay_followed() {
    let table = Table::with(&[]);
    let generations = AccessGenerations::new(table.clone(), &short_lived(10));
    let live = generations.follow_session(&session(1, "ann"), generations.sweep());
    for _ in 0..8 {
        generations.revalidate().await.unwrap();
        assert!(generations.is_live(&live), "used every period");
    }
}

#[tokio::test]
async fn past_the_bound_a_session_is_never_served_unless_its_user_listens() {
    let table = Table::with(&["p1"]);
    let generations = AccessGenerations::new(table.clone(), &short_lived(1));
    let first = generations.follow_session(&session(1, "ann"), generations.sweep());
    let over = generations.follow_session(&session(2, "bob"), generations.sweep());
    assert!(generations.is_live(&first));
    assert!(!generations.is_live(&over), "not followed: read every time");
    let listening = generations
        .follow(&p("p1"), &signed_in("bob"))
        .await
        .unwrap();
    let listened = generations.follow_session(&session(2, "bob"), generations.sweep());
    assert!(
        generations.is_live(&listened),
        "a listener's session is followed"
    );
    drop(listening);
    let later = generations.follow_session(&session(3, "bob"), generations.sweep());
    assert!(!generations.is_live(&later), "no longer listened");
}

#[tokio::test]
async fn a_listener_hears_when_one_of_its_users_sessions_ends() {
    let table = Table::with(&["p1"]);
    let generations = view(&table);
    let ann = session(1, "ann");
    generations.follow_session(&ann, generations.sweep());
    generations.follow_session(&session(2, "bob"), generations.sweep());
    let mut changes = generations
        .follow(&p("p1"), &signed_in("ann"))
        .await
        .unwrap();
    let mut robot = generations
        .follow(&p("p1"), &Identity::anonymous())
        .await
        .unwrap();
    end(&table, &session(2, "bob"));
    generations.revalidate().await.unwrap();
    let quiet = tokio::time::timeout(Duration::from_millis(20), changes.changed()).await;
    assert!(quiet.is_err(), "another user's session ended");

    end(&table, &ann);
    generations.revalidate().await.unwrap();
    assert_eq!(changes.changed().await, AccessChange::Moved);
    let quiet = tokio::time::timeout(Duration::from_millis(20), robot.changed()).await;
    assert!(quiet.is_err(), "not a session's listener");
}
