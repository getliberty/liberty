//! Registration and resume (W5 brief §4.1). Human review: the resume
//! protocol and the registration order.

use std::time::Duration;

use liberty_core::{HistoryLimits, ListenLimits};
use liberty_listen::{ListenError, Opening};
use liberty_store::run_history_maintenance_once;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, events, opened, quiet, sequenced};

fn ids(got: &[serde_json::Value]) -> Vec<&str> {
    got.iter()
        .map(|event| event["id"].as_str().unwrap())
        .collect()
}

#[sqlx::test]
async fn subscriber_registered_at_head_gets_exactly_later_transactions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    sequenced(&lake, 1).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    lake.commit("t2", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    assert_eq!(ids(&events(&mut sub, 1).await), ["t2#b"]);
}

#[sqlx::test]
async fn resume_with_known_event_sends_welcomeback_then_rest_of_transaction_then_later(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"b","_type":"t"}}]"#,
    )
    .await;
    lake.commit("t2", r#"[{"create":{"_id":"c","_type":"t"}}]"#)
        .await;
    sequenced(&lake, 2).await;
    let mut listener = Listener::new("*");
    listener.resume = Some("t1#a".to_owned());
    let mut sub = lake.listen(listener).await;
    assert_eq!(opened(&sub), Opening::Welcomeback);
    lake.commit("t3", r#"[{"create":{"_id":"d","_type":"t"}}]"#)
        .await;
    let got = events(&mut sub, 3).await;
    assert_eq!(ids(&got), ["t1#b", "t2#c", "t3#d"]);
    // The rest of t1 keeps the original stream's counters.
    assert_eq!(got[0]["transactionTotalEvents"], 2);
    assert_eq!(got[0]["transactionCurrentEvent"], 2);
    quiet(&mut sub, Duration::from_millis(300)).await;
}

/// Resuming from every event of a recorded stream yields exactly the rest
/// of the stream.
#[sqlx::test]
async fn resume_from_any_event_yields_the_exact_suffix(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut live = lake.listen(Listener::new("*[_type == 't']")).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"b","_type":"u"}},{"create":{"_id":"c","_type":"t"}}]"#,
    )
    .await;
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"n":1}}}]"#)
        .await;
    lake.commit("t3", r#"[{"createOrReplace":{"_id":"c","_type":"u"}}]"#)
        .await;
    let recorded = events(&mut live, 4).await;
    for (seen, event) in recorded.iter().enumerate() {
        let mut listener = Listener::new("*[_type == 't']");
        listener.resume = Some(event["id"].as_str().unwrap().to_owned());
        let mut sub = lake.listen(listener).await;
        assert_eq!(opened(&sub), Opening::Welcomeback);
        let rest = events(&mut sub, recorded.len() - seen - 1).await;
        assert_eq!(rest, recorded[seen + 1..], "resumed after {}", event["id"]);
        quiet(&mut sub, Duration::from_millis(100)).await;
    }
}

#[sqlx::test]
async fn resume_unknown_or_too_old_sends_reset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ListenLimits {
        resume_max_events: 1,
        ..ListenLimits::DEFAULT
    };
    let lake = Lake::with_limits(pool, &connect, limits).await;
    for (txn, id) in [("t1", "a"), ("t2", "b"), ("t3", "c")] {
        let create = format!(r#"[{{"create":{{"_id":"{id}","_type":"t"}}}}]"#);
        lake.commit(txn, &create).await;
    }
    sequenced(&lake, 3).await;
    for (token, opening) in [
        ("nope#a", Opening::Reset),
        ("t1#a", Opening::Reset),
        ("t2#b", Opening::Welcomeback),
    ] {
        let mut listener = Listener::new("*");
        listener.resume = Some(token.to_owned());
        let sub = lake.listen(listener).await;
        assert_eq!(opened(&sub), opening, "{token}");
    }
}

#[sqlx::test]
async fn malformed_resume_token_is_refused(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = Listener::new("*");
    listener.resume = Some("no-hash".to_owned());
    assert!(matches!(
        lake.try_listen(listener).await,
        Err(ListenError::ResumeToken(_))
    ));
}

#[sqlx::test]
async fn listener_resume_before_retention_is_a_restart(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#)
        .await;
    sequenced(&lake, 2).await;
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
    ] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .execute(&lake.db)
            .await
            .unwrap();
    }
    lake.commit("t3", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    sequenced(&lake, 3).await;
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '5 days')",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    run_history_maintenance_once(&lake.store, HistoryLimits::DEFAULT)
        .await
        .unwrap();
    for (token, expected) in [
        ("t1#a", Opening::Reset),
        ("t2#a", Opening::Reset),
        ("t3#b", Opening::Welcomeback),
    ] {
        let mut listener = Listener::new("*");
        listener.resume = Some(token.to_owned());
        let sub = lake.listen(listener).await;
        assert_eq!(opened(&sub), expected, "{token}");
    }
}

/// A filter indexed by id still needs bodies to test its other conjunct.
/// Replay after a newer write must reconstruct the same transaction suffix,
/// including ordinals and transitions, even though the live pass is sparse.
#[sqlx::test]
async fn sparse_live_filter_and_historical_resume_agree(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let filtered = || Listener::new("*[_id in ['a', 'c'] && n > 0]");
    let mut live = lake.listen(filtered()).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"post","n":1}},
            {"create":{"_id":"b","_type":"post","n":1}},
            {"create":{"_id":"c","_type":"post","n":1}}]"#,
    )
    .await;
    lake.commit(
        "t2",
        r#"[{"patch":{"id":"a","set":{"n":2}}},
            {"patch":{"id":"b","set":{"n":2}}},
            {"patch":{"id":"c","set":{"n":0}}}]"#,
    )
    .await;
    lake.commit("t3", r#"[{"patch":{"id":"c","set":{"n":3}}}]"#)
        .await;
    let recorded = events(&mut live, 5).await;
    assert_eq!(ids(&recorded), ["t1#a", "t1#c", "t2#a", "t2#c", "t3#c"]);
    assert_eq!(recorded[3]["transition"], "disappear");
    assert_eq!(recorded[3]["transactionTotalEvents"], 2);
    assert_eq!(recorded[4]["transition"], "appear");

    let mut listener = filtered();
    listener.resume = Some("t2#a".to_owned());
    let mut backfill = lake.listen(listener).await;
    assert_eq!(opened(&backfill), Opening::Welcomeback);
    assert_eq!(events(&mut backfill, 2).await, recorded[3..]);
}
