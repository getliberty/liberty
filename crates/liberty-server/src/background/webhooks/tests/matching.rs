//! One change model, two consumers (decision `2026-12-18-one-change-model`):
//! over random transactions on published, draft and release-version ids,
//! a webhook fires exactly where a listener with the same filter sees the
//! change arrive or stay. For each filter of [`FILTERS`] (all access,
//! drafts and versions on):
//!
//! - webhook create ⇔ listener `appear` of a created document;
//! - webhook update ⇔ listener `appear` or `update` of an updated one
//!   (an update the filter stops selecting is a listener's `disappear`
//!   and no webhook's);
//! - webhook delete ⇔ listener `disappear` of a deleted one.
//!
//! The transactions come from a deterministic proptest runner (generated
//! up front: the store is async), so a failure prints the script that
//! made it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use liberty_core::{Limits, ListenLimits};
use liberty_groq::{EvalContext, Mode, ParseOptions};
use liberty_listen::{EventShape, Hub, ListenFilter, ListenerSpec, Subscription, Visible};
use liberty_manage::webhook::Operation;
use liberty_store::{ChangeKind, ChangedTxn, Materializer, NoCache, ReadAccess, Seq};
use liberty_wire::ListenVisibility;
use proptest::prelude::*;
use proptest::strategy::ValueTree as _;
use proptest::test_runner::TestRunner;
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::evaluate::fire;
use super::super::profiles::Profiles;
use super::harness::*;

/// The filters both consumers run: a type, a field's presence, a delta
/// function, and the two sides compared.
const FILTERS: [&str; 4] = [
    "_type == 'post'",
    "defined(x)",
    "delta::changedAny(x)",
    "before().x != after().x",
];

/// Published, draft and release-version ids.
const IDS: [&str; 5] = ["a", "b", "drafts.a", "drafts.b", "versions.r1.a"];

/// The last transaction: a create every filter selects, so each listener
/// has seen everything once it sees this.
const SENTINEL: &str = "sentinel";

/// One mutation on `IDS[id]`: `Some((type, x))` writes it, `None` deletes it.
type Write = (usize, Option<(bool, Option<u8>)>);

fn transactions() -> Vec<Vec<Write>> {
    let write = (
        0..IDS.len(),
        prop::option::weighted(0.6, (any::<bool>(), prop::option::of(0..2u8))),
    );
    // At least one write a transaction: one that changes nothing is never
    // sequenced.
    let txn = prop::collection::btree_map(write.0, write.1, 1..=3)
        .prop_filter("a write", |writes| writes.values().any(Option::is_some))
        .prop_map(|writes| writes.into_iter().collect::<Vec<_>>());
    let script = prop::collection::vec(txn, 32..=48);
    let mut runner = TestRunner::deterministic();
    script.new_tree(&mut runner).expect("a script").current()
}

/// Transaction `n`'s mutations: each write stamps `n`, so it changes its
/// document even when its type and `x` stay.
fn mutations(n: usize, writes: &[Write]) -> Json {
    let one = |(id, write): &Write| match write {
        Some((post, x)) => {
            let kind = if *post { "post" } else { "page" };
            let mut doc = json!({"_id": IDS[*id], "_type": kind, "n": n});
            if let Some(x) = x {
                doc["x"] = json!(x);
            }
            json!({"createOrReplace": doc})
        }
        None => json!({"delete": {"id": IDS[*id]}}),
    };
    Json::Array(writes.iter().map(one).collect())
}

/// (transaction, document).
type Change = (String, String);

/// (transaction, document, the operation it fired or was seen as:
/// `Operation::as_str`).
type Seen = BTreeSet<(String, String, &'static str)>;

#[sqlx::test(migrations = false)]
async fn webhooks_fire_where_listeners_see_the_change_arrive_or_stay(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let hub = Hub::new(lake.store.clone(), ListenLimits::DEFAULT);
    let mut listeners = Vec::new();
    for filter in FILTERS {
        listeners.push(listen(&lake, &hub, filter).await);
    }
    let script = transactions();
    for (n, writes) in script.iter().enumerate() {
        lake.commit(&format!("t{n}"), mutations(n, writes)).await;
    }
    let sentinel = json!([{"create": {"_id": SENTINEL, "_type": "post", "x": 1}}]);
    lake.commit("sentinel", sentinel).await;
    let (fired, kinds) = fired(&lake).await;
    for (index, sub) in listeners.iter_mut().enumerate() {
        let seen = seen(sub, &kinds).await;
        assert_eq!(fired[index], seen, "{}: {script:?}", FILTERS[index]);
    }
}

/// A live listener on `*[filter]` seeing every document.
async fn listen(lake: &Lake, hub: &Hub, filter: &str) -> Subscription {
    let api = liberty_core::api_version!(2025, 2, 19);
    let text = format!("*[{filter}]");
    let options = ParseOptions::for_api(Mode::Delta, api);
    let cx = EvalContext::new(liberty_groq::DateTime::EPOCH);
    let project = &lake.ds.scope.project;
    let query = lake.wiring.queries.compile(project, &text, &options, &cx);
    let limits = Limits::DEFAULT.query;
    let filter = ListenFilter::new(
        query.expect("compiles"),
        &text,
        (liberty_groq::Params::new(), liberty_groq::Caller::default()),
        api,
        limits,
    );
    let spec = ListenerSpec {
        filter: Arc::new(filter.expect("a listener filter")),
        visible: Visible::new(ReadAccess::All, true),
        shape: EventShape {
            result: false,
            previous: false,
            mutations: false,
            effects: false,
            visibility: ListenVisibility::Transaction,
        },
    };
    hub.subscribe(&lake.ds, spec, None)
        .await
        .expect("subscribes")
}

/// What one hook per filter fires on, each transaction of the log
/// through the worker's own decision, and the kind of every change.
async fn fired(lake: &Lake) -> (Vec<Seen>, BTreeMap<Change, ChangeKind>) {
    let mut profiles = Profiles::new(&lake.wiring, 8);
    let outbox = lake.store.webhook_outbox();
    let mut hooks = Vec::new();
    for (n, filter) in FILTERS.iter().enumerate() {
        let rule = json!({"on": ["create", "update", "delete"], "filter": filter});
        let fields = json!({"name": format!("hook-{n}"), "url": "http://127.0.0.1:9/in",
            "rule": rule, "include_drafts": true, "include_all_versions": true});
        let id = lake.hook(fields).await;
        let stored = outbox.hook(&id).await.expect("read").expect("a hook");
        hooks.push(profiles.open(&stored).expect("opens"));
    }
    let entries = lake.store.log_since(&lake.ds, Seq::ORIGIN, 1_000).await;
    let bodies = Materializer::new(lake.store.clone(), lake.ds.clone(), Arc::new(NoCache));
    let (mut seen, mut kinds) = (vec![Seen::new(); FILTERS.len()], BTreeMap::new());
    for entry in entries.expect("the log") {
        let txn = Arc::new(ChangedTxn::decode(entry).expect("decodes"));
        let budget = (&limits(), Limits::DEFAULT.query);
        let (fired, _) = fire((&lake.store, &lake.ds, &bodies), &txn, &hooks, budget)
            .await
            .expect("decided");
        for doc in &txn.docs {
            let change = (txn.txn.to_string(), doc.id_text.to_string());
            kinds.insert(change, doc.kind.clone());
        }
        for fired in fired {
            let (txn, id) = (txn.txn.to_string(), fired.document.to_string());
            seen[fired.hook].insert((txn, id, fired.operation.as_str()));
        }
    }
    (seen, kinds)
}

/// A listener's events up to the sentinel's, as the operation a webhook
/// fires for each (none for an update the filter stops selecting).
async fn seen(sub: &mut Subscription, kinds: &BTreeMap<Change, ChangeKind>) -> Seen {
    let mut seen = Seen::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), sub.next()).await;
        let frame = next
            .expect("an event within 10 s")
            .expect("open")
            .expect("an event");
        let data: Vec<u8> = frame
            .data()
            .iter()
            .flat_map(|chunk| chunk.to_vec())
            .collect();
        let event: Json = serde_json::from_slice(&data).expect("JSON");
        let field = |name: &str| event[name].as_str().expect(name).to_owned();
        let change = (field("transactionId"), field("documentId"));
        let kind = kinds.get(&change).expect("a change of the log");
        let operation = match (kind, event["transition"].as_str()) {
            (ChangeKind::Created, Some("appear")) => Some(Operation::Create),
            (ChangeKind::Updated(_), Some("appear" | "update")) => Some(Operation::Update),
            (ChangeKind::Updated(_), Some("disappear")) => None,
            (ChangeKind::Deleted(_), Some("disappear")) => Some(Operation::Delete),
            (kind, transition) => panic!("{transition:?} of a {kind:?} change {change:?}"),
        };
        let done = change.1 == SENTINEL;
        if let Some(operation) = operation {
            seen.insert((change.0, change.1, operation.as_str()));
        }
        if done {
            return seen;
        }
    }
}
