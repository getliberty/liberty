//! The wire facts of `mutation` events through a
//! real commit, sequencer and tailer.

use liberty_listen::Opening;
use liberty_store::ReadAccess;
use liberty_wire::{ListenEvent, MutationEvent};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, events, opened, quiet, sequenced};

/// Studio's commit loop: its pair listener echoes the transaction it
/// sent, with the count of the transaction's events and mendoza effects
/// (also without mutations); `_rev` (resultRev) is the transaction id.
#[sqlx::test]
async fn pair_listener_echoes_own_transaction_with_effects(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut sub = lake.listen(Listener::pair("a")).await;
    assert_eq!(opened(&sub), Opening::Welcome);
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"drafts.a","_type":"post"}},{"create":{"_id":"a","_type":"post"}}]"#,
    )
    .await;
    let got = events(&mut sub, 2).await;
    for (event, (id, current)) in got.iter().zip([("a", 1), ("drafts.a", 2)]) {
        assert_eq!(event["documentId"], id);
        assert_eq!(event["id"], format!("t1#{id}"));
        assert_eq!(event["eventId"], format!("t1#{id}"));
        assert_eq!(event["transactionId"], "t1");
        assert_eq!(event["resultRev"], "t1");
        assert_eq!(event["identity"], "u1");
        assert_eq!(event["transition"], "appear");
        assert_eq!(event["transactionTotalEvents"], 2);
        assert_eq!(event["transactionCurrentEvent"], current);
        assert!(
            event.get("previousRev").is_none(),
            "created: no previousRev"
        );
        assert!(event.get("mutations").is_none(), "includeMutations=false");
        assert!(event["effects"]["apply"].is_array() && event["effects"]["revert"].is_array());
    }
}

#[sqlx::test]
async fn event_carries_previous_and_result_rev(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"post","n":1}}]"#)
        .await;
    // Commit returns before the sequencer stamps: wait, so the listener
    // registers after t1.
    sequenced(&lake, 1).await;
    let mut listener = Listener::pair("a");
    listener.shape.result = true;
    listener.shape.previous = true;
    listener.shape.mutations = true;
    listener.shape.effects = false;
    let mut sub = lake.listen(listener).await;
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#)
        .await;
    let [event] = <[_; 1]>::try_from(events(&mut sub, 1).await).unwrap();
    assert_eq!(event["previousRev"], "t1");
    assert_eq!(event["resultRev"], "t2");
    assert_ne!(event["previousRev"], event["resultRev"]);
    assert_eq!(event["transition"], "update");
    assert_eq!(event["result"]["n"], 2);
    assert_eq!(event["result"]["_rev"], "t2");
    assert_eq!(event["previous"]["n"], 1);
    assert_eq!(
        event["mutations"],
        json!([{"patch":{"id":"a","set":{"n":2}}}])
    );
    assert!(event.get("effects").is_none(), "no effectFormat");
    // The data parses as the wire DTO (the client's view of the event).
    let mut tagged = event.clone();
    tagged["type"] = json!("mutation");
    tagged.as_object_mut().unwrap().remove("id");
    let parsed: ListenEvent = serde_json::from_value(tagged).unwrap();
    let ListenEvent::Mutation(parsed) = parsed else {
        panic!("not a mutation")
    };
    let parsed: MutationEvent = *parsed;
    assert_eq!(parsed.result_rev.as_str(), "t2");
}

#[sqlx::test]
async fn created_document_has_null_previous_and_deleted_has_no_result(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = Listener::pair("a");
    listener.shape.result = true;
    listener.shape.previous = true;
    let mut sub = lake.listen(listener).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"post"}}]"#)
        .await;
    lake.commit("t2", r#"[{"delete":{"id":"a"}}]"#).await;
    let [created, deleted] = <[_; 2]>::try_from(events(&mut sub, 2).await).unwrap();
    assert_eq!(created["previous"], json!(null));
    assert_eq!(created["result"]["_id"], "a");
    assert_eq!(deleted["transition"], "disappear");
    assert!(deleted.get("result").is_none(), "OQ-21 default");
    assert_eq!(deleted["previous"]["_rev"], "t1");
}

/// A type filter: appear on create, update on edit, disappear when the
/// type changes; the other document of the transaction does not count.
#[sqlx::test]
async fn transitions_and_totals_follow_the_filter_before_and_after(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut sub = lake.listen(Listener::new("*[_type == 'post']")).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"post"}},{"create":{"_id":"b","_type":"other"}}]"#,
    )
    .await;
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"n":1}}}]"#)
        .await;
    lake.commit("t3", r#"[{"createOrReplace":{"_id":"a","_type":"other"}}]"#)
        .await;
    lake.commit("t4", r#"[{"createOrReplace":{"_id":"b","_type":"post"}}]"#)
        .await;
    let got = events(&mut sub, 4).await;
    let seen: Vec<_> = got
        .iter()
        .map(|e| (e["id"].as_str().unwrap(), e["transition"].as_str().unwrap()))
        .collect();
    assert_eq!(
        seen,
        [
            ("t1#a", "appear"),
            ("t2#a", "update"),
            ("t3#a", "disappear"),
            ("t4#b", "appear")
        ]
    );
    assert_eq!(got[0]["transactionTotalEvents"], 1);
}

#[sqlx::test]
async fn anonymous_listener_never_sees_drafts(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = Listener::new("*");
    listener.visible.access = ReadAccess::PublicRootIds;
    let mut sub = lake.listen(listener).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"drafts.a","_type":"post"}},{"create":{"_id":"a","_type":"post"}}]"#,
    )
    .await;
    let [event] = <[_; 1]>::try_from(events(&mut sub, 1).await).unwrap();
    assert_eq!(event["documentId"], "a");
    assert_eq!(
        event["transactionTotalEvents"], 1,
        "hidden documents do not count"
    );
}

#[sqlx::test]
async fn include_all_versions_false_hides_versions_keeps_drafts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = Listener::new("*");
    listener.visible.classes.versions = false;
    let mut sub = lake.listen(listener).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"post"}},{"create":{"_id":"drafts.a","_type":"post"}}]"#,
    )
    .await;
    let [event] = <[_; 1]>::try_from(events(&mut sub, 1).await).unwrap();
    assert_eq!(event["documentId"], "drafts.a");
    quiet(&mut sub, std::time::Duration::from_millis(300)).await;
}
