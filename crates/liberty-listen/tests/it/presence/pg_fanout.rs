//! Two-node PostgreSQL `LISTEN`/`NOTIFY` Studio live presence fan-out tests:
//! proves Node A's announce and disconnect reach Node B's subscriber without
//! double-delivering on Node A (own-echo suppression).

use std::time::Duration;

use liberty_core::{DatasetScope, PresenceLimits};
use liberty_listen::{PresenceHub, PresenceRecv};
use liberty_store::{Store, StoreOptions};
use liberty_wire::presence::{DisconnectPayload, PresenceEvent, StatePayload};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const WAIT: Duration = Duration::from_secs(5);

fn scope(project: &str, dataset: &str) -> DatasetScope {
    DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

#[sqlx::test(migrations = false)]
async fn two_nodes_fan_out_presence_over_postgres_without_double_delivery(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store_a = Store::from_pool(
        pool.clone().connect_lazy_with(connect.clone()),
        StoreOptions::TEST,
    )
    .unwrap();
    let store_b = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();

    let node_a = PresenceHub::pg(store_a, PresenceLimits::DEFAULT);
    let node_b = PresenceHub::pg(store_b, PresenceLimits::DEFAULT);
    let ds = scope("p1", "d1");

    let mut alice = node_a.open_session(ds.clone(), "u-alice".into());
    let mut bob = node_b.open_session(ds.clone(), "u-bob".into());
    let mut other = node_b.open_session(scope("p1", "d2"), "u-other".into());

    let (_sub_a, mut rx_a) = alice.subscribe().unwrap();
    let (_sub_b, mut rx_b) = bob.subscribe().unwrap();
    let (_sub_o, mut rx_o) = other.subscribe().unwrap();

    // Wait briefly until Node B's lazy PG LISTEN session is active by
    // polling with a probe rollCall from Node A until Node B observes it.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        alice.roll_call("warmup".into()).await.unwrap();
        assert!(matches!(rx_a.recv().await, PresenceRecv::Event(_)));
        if let Ok(PresenceRecv::Event(_)) =
            tokio::time::timeout(Duration::from_millis(100), rx_b.recv()).await
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Node B did not receive presence NOTIFY from Node A within {WAIT:?}"
        );
    }

    let locations = vec![json!({
        "type": "document",
        "documentId": "doc-42",
        "path": ["title"]
    })];
    alice
        .announce("sess-alice".into(), locations.clone())
        .await
        .unwrap();

    // Node A receives the state event ONCE (local delivery; PG NOTIFY own-echo suppressed).
    let PresenceRecv::Event(ev_a) = tokio::time::timeout(WAIT, rx_a.recv()).await.unwrap() else {
        panic!("expected local event on Node A");
    };
    assert_eq!(
        serde_json::from_str::<PresenceEvent>(&ev_a).unwrap(),
        PresenceEvent::State {
            i: "u-alice".into(),
            m: StatePayload {
                session_id: "sess-alice".into(),
                locations: locations.clone(),
            },
        }
    );

    // Node B receives the exact same event over PG NOTIFY, after whichever
    // probes were still on their way (however long they took).
    let ev_b = loop {
        let PresenceRecv::Event(event) = tokio::time::timeout(WAIT, rx_b.recv()).await.unwrap()
        else {
            panic!("expected remote event on Node B");
        };
        let parsed = serde_json::from_str::<PresenceEvent>(&event).unwrap();
        if !matches!(parsed, PresenceEvent::RollCall { .. }) {
            break event;
        }
    };
    assert_eq!(ev_b, ev_a);

    // Confirm Node A did NOT get a duplicate echo back from Postgres.
    assert!(
        tokio::time::timeout(Duration::from_millis(100), rx_a.recv())
            .await
            .is_err(),
        "Node A must suppress its own PG NOTIFY echo"
    );

    // Different dataset on Node B received nothing.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), rx_o.recv())
            .await
            .is_err(),
        "other dataset must stay isolated"
    );

    // Closing Alice's session on Node A broadcasts disconnect to Node B for both sessions.
    alice.close().await;
    let mut disconnects = Vec::new();
    for _ in 0..2 {
        let PresenceRecv::Event(ev) = tokio::time::timeout(WAIT, rx_b.recv()).await.unwrap() else {
            panic!("expected disconnect event on Node B");
        };
        disconnects.push(serde_json::from_str::<PresenceEvent>(&ev).unwrap());
    }
    assert!(disconnects.contains(&PresenceEvent::Disconnect {
        i: "u-alice".into(),
        m: DisconnectPayload {
            session: "sess-alice".into(),
        },
    }));
    assert!(disconnects.contains(&PresenceEvent::Disconnect {
        i: "u-alice".into(),
        m: DisconnectPayload {
            session: "warmup".into(),
        },
    }));

    node_a.shutdown();
    node_b.shutdown();
}
