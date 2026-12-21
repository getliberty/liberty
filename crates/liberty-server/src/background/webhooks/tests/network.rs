//! The SSRF guard at send time: an address that changed since the hook
//! was saved (DNS rebinding) is refused and never connected to; a name
//! that still resolves to an allowed address is connected to at exactly
//! that address; a redirect is not followed.

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use http::StatusCode;
use liberty_core::WebhookLimits;
use liberty_manage::hooks::Attempts;

use super::harness::*;
use super::receiver::{Receiver, Reply};

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const PRIVATE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7));

#[sqlx::test(migrations = false)]
async fn delivery_refuses_private_targets(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    lake.resolver.answer(&[LOCAL]);
    let url = format!("http://hook.test:{}/in", receiver.addr.port());
    let hook = lake.hook(json!({"url": url})).await;

    lake.resolver.answer(&[PRIVATE]);
    lake.commit("t1", create("a", "post", "Rebound")).await;
    let mut node = lake.workers();
    node.until_all(&lake, &hook, "failure").await;
    assert!(receiver.received().is_empty(), "never connected");
    let attempts = lake
        .run(Attempts {
            project: "p1".parse().expect("p"),
            hook: hook.clone(),
            message: None,
            state: None,
            offset: None,
            limit: None,
        })
        .await;
    let reasons: Vec<_> = attempts
        .iter()
        .map(|a| a.failure_reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("other")], "refused, not retried");

    // Resolving to the allowed address again, the name is connected to
    // at that address.
    lake.resolver.answer(&[LOCAL]);
    lake.commit("t2", create("b", "post", "Back")).await;
    node.until(|| receiver.received().len() == 1).await;
    assert_eq!(receiver.received()[0].json()["_id"], "b");
}

#[sqlx::test(migrations = false)]
async fn a_redirect_is_not_followed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let elsewhere = receiver.url("/elsewhere");
    let redirect = Reply {
        status: StatusCode::FOUND,
        location: Some(elsewhere),
    };
    let receiver_redirecting = Receiver::start(vec![redirect]).await;
    let hook = lake
        .hook(json!({"url": receiver_redirecting.url("/in")}))
        .await;
    lake.commit("t1", create("a", "post", "Moved")).await;
    let mut node = lake.workers();
    node.until_all(&lake, &hook, "failure").await;
    settle().await;
    assert_eq!(receiver_redirecting.received().len(), 1);
    assert!(
        receiver.received().is_empty(),
        "the redirect was not followed"
    );
    assert_eq!(messages(&lake, &hook).await, [("failure".to_owned(), 1)]);
}

/// One receiver that never answers holds one slot, not the pass: other
/// hooks, and the next messages of the same fast hook, go on meanwhile.
#[sqlx::test(migrations = false)]
async fn a_slow_receiver_delays_no_other_hook(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    let receiver = Receiver::start(Vec::new()).await;
    lake.hook(json!({"name": "slow", "url": "http://hooks.test/a"}))
        .await;
    let fast = lake
        .hook(json!({"name": "fast", "url": receiver.url("/fast")}))
        .await;
    for id in ["a", "b", "c"] {
        lake.commit(id, create(id, "post", id)).await;
    }
    // The slow hook's host never resolves while this is held.
    let _held = lake.resolver.gate.write().await;
    let mut node = lake.workers_with(WebhookLimits::DEFAULT, None);
    let all_fast = async {
        while messages(&lake, &fast).await != vec![("success".to_owned(), 0); 3] {
            node.step().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), all_fast)
        .await
        .expect("the fast hook does not wait for the slow one");
}
