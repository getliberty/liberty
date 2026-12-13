//! A Studio-like client: one listener on the pair ([`Listen`]) and two
//! copies of each document, one rebuilt from the events' effects as
//! Studio keeps HEAD (`copies`), one by replaying their mutations
//! (`replay`). An event applies only when its `previousRev` is the copy's
//! `_rev`. A listener that asks for bodies also has each event's `result`
//! checked against the stored document and `previous` against the copy
//! before the event. Every check returns what went wrong, for whom, where.

use std::collections::{BTreeMap, HashSet};

use liberty_testkit::{TestServer, TestStream};
use liberty_value::Value;

use super::copies::{json, set, studio_apply};
use super::replay::replay;
use super::steps::Written;
use super::wire::{listen_path, next, snapshot};
use crate::data::lake::{ADMIN, HOST};

/// What a client's listener asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Listen {
    /// Studio's pair listener (`getPairListener`: `@sanity/client` drops
    /// the falsy `includeResult: false`, so no bodies).
    Pair,
    /// Also `result` and `previous` (`includeResult`,
    /// `includePreviousRevision`): the listener needs bodies.
    Bodies,
    /// [`Listen::Bodies`] with a `_type` filter, matched on the bodies.
    BodiesOfType,
}

/// One client.
pub(super) struct StudioClient {
    name: String,
    listen: Listen,
    stream: TestStream,
    /// By id: the copy rebuilt from effects (Studio's HEAD).
    heads: BTreeMap<String, Value>,
    /// By id: the copy rebuilt by replaying mutations.
    replayed: BTreeMap<String, Value>,
    /// By id: the transaction its snapshot copy is at. That transaction's
    /// event may still come after `welcome` (it was sequenced after the
    /// listener opened); Studio's `discardChainTo` drops it, once.
    snapshot_txns: BTreeMap<String, String>,
    /// Every event id received: each arrives once.
    seen: HashSet<String>,
}

impl StudioClient {
    /// Opens client `name` on the pair `ids` and takes its snapshot after
    /// `welcome`, as Studio does.
    pub(super) async fn open(
        server: &TestServer,
        name: &str,
        ids: &[String; 2],
        listen: Listen,
    ) -> Self {
        let mut stream = server
            .open_stream(HOST, &listen_path(ids, listen), &[ADMIN])
            .await;
        let welcome = next(&mut stream).await.expect("welcome");
        assert_eq!(welcome.0, "welcome", "{name}: the first event");
        let mut heads = BTreeMap::new();
        let mut snapshot_txns = BTreeMap::new();
        for id in ids {
            if let Some(doc) = snapshot(server, id).await {
                let rev = doc
                    .get("_rev")
                    .and_then(Value::as_str)
                    .expect("a stored _rev");
                snapshot_txns.insert(id.clone(), rev.to_owned());
                heads.insert(id.clone(), doc);
            }
        }
        Self {
            name: name.to_owned(),
            listen,
            stream,
            replayed: heads.clone(),
            heads,
            snapshot_txns,
            seen: HashSet::new(),
        }
    }

    /// The client's copy of `id` (its HEAD).
    pub(super) fn head(&self, id: &str) -> Option<&Value> {
        self.heads.get(id)
    }

    /// Receives the events of `written`, in commit order, and only those:
    /// per transaction one event per written document, in id order,
    /// numbered `1..=total`.
    pub(super) async fn receive(&mut self, written: &[Written]) -> Result<(), String> {
        for txn in written {
            let total = txn.docs.len();
            for (index, (id, stored)) in txn.docs.iter().enumerate() {
                let expected = format!("{}#{id}", txn.txn);
                let (name, event_id, data) = self.next_new(&expected).await?;
                let at = format!("{}: event {event_id} ({name})", self.name);
                if name != "mutation" || event_id != expected {
                    return Err(format!("{at}: expected {expected}: {data}"));
                }
                let counters = (
                    &data["transactionTotalEvents"],
                    &data["transactionCurrentEvent"],
                );
                if counters != (&total.into(), &(index + 1).into()) {
                    return Err(format!(
                        "{at}: counters {counters:?}, want {total}/{}",
                        index + 1
                    ));
                }
                self.apply(id, &data, stored.as_ref())
                    .map_err(|error| format!("{at}: {error}"))?;
            }
        }
        Ok(())
    }

    /// The next event that is not the one of a snapshot's transaction.
    /// Every event id arrives once; a mutation event names its document.
    async fn next_new(
        &mut self,
        expected: &str,
    ) -> Result<(String, String, serde_json::Value), String> {
        loop {
            let (name, event_id, data) = next(&mut self.stream)
                .await
                .ok_or_else(|| format!("{}: no event for {expected}", self.name))?;
            if !self.seen.insert(event_id.clone()) {
                return Err(format!("{}: {event_id} received twice", self.name));
            }
            if name != "mutation" {
                return Ok((name, event_id, data));
            }
            let field = |key: &str| {
                data[key].as_str().map(str::to_owned).ok_or_else(|| {
                    format!("{}: mutation {event_id} has no {key}: {data}", self.name)
                })
            };
            let (document, txn) = (field("documentId")?, field("transactionId")?);
            if self.snapshot_txns.get(&document) == Some(&txn) {
                self.snapshot_txns.remove(&document);
                continue;
            }
            return Ok((name, event_id, data));
        }
    }

    /// Applies one mutation event to both copies of `id`; `stored` is the
    /// document as the event's transaction left it.
    fn apply(
        &mut self,
        id: &str,
        event: &serde_json::Value,
        stored: Option<&Value>,
    ) -> Result<(), String> {
        let text = |key: &str| event[key].as_str().map(str::to_owned);
        let (previous, result) = (text("previousRev"), text("resultRev"));
        let result = result.ok_or("no resultRev")?;
        let head = self.heads.get(id);
        let head_rev = head.and_then(|doc| doc.get("_rev")).and_then(Value::as_str);
        if previous.as_deref() != head_rev || previous.as_deref() == Some(result.as_str()) {
            return Err(format!(
                "rev chain broken: previousRev {previous:?} → {result}, copy at {head_rev:?}"
            ));
        }
        let next = studio_apply(head, &event["effects"]["apply"], &result)?;
        let transition = match (head, &next) {
            (None, Some(_)) => "appear",
            (Some(_), None) => "disappear",
            _ => "update",
        };
        if event["transition"] != transition {
            return Err(format!(
                "transition {}, want {transition}",
                event["transition"]
            ));
        }
        if self.listen != Listen::Pair {
            bodies(event, head, stored, transition)?;
        }
        let mutations = event["mutations"].to_string();
        let timestamp = text("timestamp").ok_or("no timestamp")?;
        let replayed = replay(id, self.replayed.get(id), &mutations, &result, &timestamp)?;
        if json(next.as_ref()) != json(replayed.as_ref()) {
            return Err(format!(
                "effects and mutations disagree:\n effects:   {}\n mutations: {}\n from:      {mutations}",
                json(next.as_ref()),
                json(replayed.as_ref())
            ));
        }
        set(&mut self.heads, id, next);
        set(&mut self.replayed, id, replayed);
        Ok(())
    }

    /// Both copies of every id in `truth` equal the stored document.
    pub(super) fn converged(&self, truth: &BTreeMap<String, Option<Value>>) -> Result<(), String> {
        for (id, stored) in truth {
            for (copy, copies) in [("effects", &self.heads), ("mutations", &self.replayed)] {
                let (have, want) = (json(copies.get(id)), json(stored.as_ref()));
                if have != want {
                    let name = &self.name;
                    return Err(format!(
                        "{name} diverged on {id} ({copy}):\n have {have}\n want {want}"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// An event's bodies: `previous` is the client's copy before it (`null`
/// for a create), `result` the stored document at `resultRev` (absent
/// when it disappears), `_rev` included in both.
fn bodies(
    event: &serde_json::Value,
    head: Option<&Value>,
    stored: Option<&Value>,
    transition: &str,
) -> Result<(), String> {
    let previous = event.get("previous").ok_or("no previous")?;
    if *previous != json(head) {
        return Err(format!("previous {previous}, want {}", json(head)));
    }
    let want = (transition != "disappear").then(|| json(stored));
    if event.get("result") != want.as_ref() {
        return Err(format!("result {:?}, want {want:?}", event.get("result")));
    }
    Ok(())
}
