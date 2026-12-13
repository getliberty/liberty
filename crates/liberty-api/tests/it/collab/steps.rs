//! Studio-style writes on one document pair ([`Step`]) and running them
//! ([`Session`]). An edit is what Studio's form sends: one `patch`
//! mutation per form patch (after a `createIfNotExists` of the draft from
//! the published document when the client has no draft), through
//! `/data/mutate` (optionally guarded by `ifRevisionID`) or as
//! `sanity.action.document.edit` actions. Clients receive events only at
//! [`Step::Settle`], so writes between settles are in flight together and
//! may be based on a stale copy.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::StatusCode;
use liberty_testkit::TestServer;
use liberty_value::Value;
use serde_json::json;

use super::client::{Listen, StudioClient};
use super::copies::json;
use super::edits::{Edit, patches};
use super::wire::snapshot;
use crate::data::lake::{ADMIN, HOST};

/// Sessions opened so far in this process.
static SESSIONS: AtomicUsize = AtomicUsize::new(0);

/// How an edit reaches the server.
#[derive(Debug, Clone, Copy)]
pub(super) enum Via {
    Mutate,
    /// `/data/mutate` with `ifRevisionID` = the client's draft `_rev` on
    /// the first patch.
    MutateIfRevision,
    Action,
}

/// One step of a session.
#[derive(Debug, Clone)]
pub(super) enum Step {
    Edit {
        client: usize,
        edit: Edit,
        via: Via,
    },
    Publish {
        client: usize,
    },
    Discard {
        client: usize,
    },
    /// Every client receives what was committed since the last settle.
    Settle,
}

/// A committed transaction and the documents of the pair it wrote, in id
/// order (the order of its events), each as it left them (`None`:
/// deleted).
#[derive(Debug, Clone)]
pub(super) struct Written {
    pub(super) txn: String,
    pub(super) docs: Vec<(String, Option<Value>)>,
}

/// One document pair, its clients and what was committed.
pub(super) struct Session<'s> {
    server: &'s TestServer,
    /// `[published, draft]`.
    pub(super) ids: [String; 2],
    pub(super) clients: Vec<StudioClient>,
    /// The stored pair after the last write.
    truth: BTreeMap<String, Option<Value>>,
    pending: Vec<Written>,
    txns: usize,
    /// This session's number in the process: its transaction ids and keys
    /// are new even on a pair an earlier session wrote.
    number: usize,
}

impl<'s> Session<'s> {
    /// `clients` clients listening as `listen` on the pair of published id
    /// `published`.
    pub(super) async fn open(
        server: &'s TestServer,
        published: &str,
        clients: usize,
        listen: Listen,
    ) -> Self {
        let ids = [published.to_owned(), format!("drafts.{published}")];
        let mut opened = Vec::with_capacity(clients);
        for index in 0..clients {
            let name = format!("client {index}");
            opened.push(StudioClient::open(server, &name, &ids, listen).await);
        }
        let mut session = Self {
            server,
            ids,
            clients: opened,
            truth: BTreeMap::new(),
            pending: Vec::new(),
            txns: 0,
            number: SESSIONS.fetch_add(1, Ordering::Relaxed),
        };
        session.truth = session.stored().await;
        session
    }

    /// Runs `steps`, then settles; every client then holds the stored pair.
    pub(super) async fn run(&mut self, steps: &[Step]) -> Result<(), String> {
        for (index, step) in steps.iter().enumerate() {
            self.step(step)
                .await
                .map_err(|error| format!("step {index} ({step:?}): {error}"))?;
        }
        self.settle().await?;
        for client in &self.clients {
            client.converged(&self.truth)?;
        }
        Ok(())
    }

    async fn step(&mut self, step: &Step) -> Result<(), String> {
        let [published, draft] = &self.ids;
        let (client, body, guarded) = match step {
            Step::Settle => return self.settle().await,
            Step::Edit { client, edit, via } => {
                let (body, guarded) = self.edit(*client, edit, *via);
                (*client, body, guarded)
            }
            Step::Publish { client } => {
                let mut action = json!({"actionType": "sanity.action.document.publish",
                    "draftId": draft, "publishedId": published});
                if let Some(rev) = self.rev(*client, published) {
                    action["ifPublishedRevisionId"] = rev.into();
                }
                (*client, json!({"actions": [action]}), None)
            }
            Step::Discard { client } => {
                let action = json!({"actionType": "sanity.action.document.discard",
                    "draftId": draft});
                (*client, json!({"actions": [action]}), None)
            }
        };
        self.commit(client, body, guarded).await
    }

    /// The request of an edit and, when guarded, the revision it expects.
    fn edit(&self, client: usize, edit: &Edit, via: Via) -> (serde_json::Value, Option<String>) {
        let [published, draft] = &self.ids;
        let head = |id: &str| self.clients[client].head(id);
        let key = format!("k{}-{}", self.number, self.txns + 1);
        let ops = patches(edit, head(draft).or_else(|| head(published)), &key);
        if let (Via::Action, Some(_)) = (via, head(draft).or_else(|| head(published))) {
            let actions: Vec<_> = ops
                .into_iter()
                .map(|patch| {
                    json!({"actionType": "sanity.action.document.edit",
                    "draftId": draft, "publishedId": published, "patch": patch})
                })
                .collect();
            return (json!({"actions": actions}), None);
        }
        let guard = match via {
            Via::MutateIfRevision => self.rev(client, draft),
            Via::Mutate | Via::Action => None,
        };
        let mut mutations = Vec::new();
        if head(draft).is_none() {
            let mut base =
                head(published).map_or(json!({"_type": "author"}), |doc| json(Some(doc)));
            base["_id"] = draft.as_str().into();
            mutations.push(json!({"createIfNotExists": base}));
        }
        for (index, mut patch) in ops.into_iter().enumerate() {
            patch["id"] = draft.as_str().into();
            // The first patch only, as `@sanity/client`'s `ifRevisionId` and
            // Studio's legacy publish send it: a later guard in the same
            // transaction meets the transaction's own revision (planner).
            if let (0, Some(rev)) = (index, &guard) {
                patch["ifRevisionID"] = rev.as_str().into();
            }
            mutations.push(json!({"patch": patch}));
        }
        (json!({"mutations": mutations}), guard)
    }

    /// The `_rev` client `client` holds of `id`.
    fn rev(&self, client: usize, id: &str) -> Option<String> {
        let doc = self.clients[client].head(id)?;
        doc.get("_rev").and_then(Value::as_str).map(str::to_owned)
    }

    /// Sends `body` as the next transaction and records what it wrote. A
    /// guarded write succeeds exactly when its revision is the stored one;
    /// a refused one writes nothing.
    async fn commit(
        &mut self,
        client: usize,
        mut body: serde_json::Value,
        guarded: Option<String>,
    ) -> Result<(), String> {
        self.txns += 1;
        let txn = format!("{}-s{}-t{}-c{client}", self.ids[0], self.number, self.txns);
        body["transactionId"] = txn.as_str().into();
        let endpoint = if body.get("actions").is_some() {
            "actions"
        } else {
            "mutate"
        };
        let path = format!("/v2025-02-19/data/{endpoint}/d1");
        let response = self
            .server
            .send("POST", HOST, &path, &[ADMIN], &body.to_string())
            .await;
        let before = std::mem::take(&mut self.truth);
        self.truth = self.stored().await;
        let docs = self.written(&before, &txn);
        let status = response.status;
        let stored_draft = before[&self.ids[1]].as_ref();
        let stored_rev = stored_draft
            .and_then(|d| d.get("_rev"))
            .and_then(Value::as_str);
        if let Some(rev) = &guarded
            && (status == StatusCode::OK) != (Some(rev.as_str()) == stored_rev)
        {
            return Err(format!(
                "ifRevisionID {rev} (stored {stored_rev:?}) answered {status}"
            ));
        }
        match status {
            StatusCode::OK => self.pending.push(Written { txn, docs }),
            status if status.is_client_error() && docs.is_empty() => {}
            status => return Err(format!("{status} wrote {docs:?}: {}", response.json())),
        }
        Ok(())
    }

    /// The documents `txn` wrote, as it left them (writes are sequential,
    /// so the stored pair now is the pair at `txn`): now at its revision,
    /// or gone since `before`. In id order.
    fn written(
        &self,
        before: &BTreeMap<String, Option<Value>>,
        txn: &str,
    ) -> Vec<(String, Option<Value>)> {
        let mut ids: Vec<&String> = self.ids.iter().collect();
        ids.retain(|id| match (&before[*id], &self.truth[*id]) {
            (_, Some(now)) => now.get("_rev").and_then(Value::as_str) == Some(txn),
            (Some(_), None) => true,
            (None, None) => false,
        });
        ids.sort();
        let at = |id: &String| (id.clone(), self.truth[id].clone());
        ids.into_iter().map(at).collect()
    }

    async fn settle(&mut self) -> Result<(), String> {
        let pending = std::mem::take(&mut self.pending);
        for client in &mut self.clients {
            client.receive(&pending).await?;
        }
        Ok(())
    }

    async fn stored(&self) -> BTreeMap<String, Option<Value>> {
        let mut docs = BTreeMap::new();
        for id in &self.ids {
            docs.insert(id.clone(), snapshot(self.server, id).await);
        }
        docs
    }
}
