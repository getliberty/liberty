//! History reads on a short, known log: documents by revision and by
//! comma-separated ids (OQ-11, OQ-34), transactions and their default form
//! (OQ-12), the NDJSON content types (OQ-15), and the events API (OQ-16).

use serde_json::json;

use super::steps::{ACTIONS_VERSION, actions, mutate};
use crate::oracle::probe::{Host, Http, Probe, Scratch};

pub(super) fn probes() -> Vec<Probe> {
    vec![history_reads(), history_events()]
}

/// `GET /<ACTIONS_VERSION>/data/<area>/<dataset>/<rest>`.
fn data_get(area: &str, rest: &str) -> Http {
    let path = format!("/{ACTIONS_VERSION}/data/{area}/<dataset>{rest}");
    Http::get(Host::Project, &path)
}

fn history_reads() -> Probe {
    let v = ACTIONS_VERSION;
    Probe {
        name: "history-reads",
        settles: "OQ-11 (comma-separated ids), OQ-12 (excludeMutations default and form), OQ-15 (NDJSON content types), OQ-34 (a time before creation)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(
                v,
                json!({"mutations": [{"create": {"_id": "h1", "_type": "post", "title": "one"}}]}),
            )
            .note("setup: h1, revision <txn:1>")
            .setup(),
            mutate(
                v,
                json!({"mutations": [{"create": {"_id": "h2", "_type": "post", "title": "two"}}]}),
            )
            .note("setup: h2, revision <txn:2>")
            .setup(),
            mutate(
                v,
                json!({"mutations": [{"patch": {"id": "h1", "set": {"title": "uno"}}}]}),
            )
            .note("setup: h1 edited, revision <txn:3>")
            .setup(),
            data_get("history", "/documents/h1,h2")
                .query("lastRevision", "true")
                .note("two ids, lastRevision"),
            data_get("history", "/documents/h1")
                .query("revision", "<txn:1>")
                .note("one id at its first revision"),
            data_get("history", "/documents/h1,h2")
                .query("revision", "<txn:1>")
                .note("two ids at a revision of one of them"),
            data_get("history", "/documents/h1")
                .query("time", "2000-01-01T00:00:00Z")
                .note("a time before the document existed"),
            data_get("history", "/transactions/h1")
                .note("transactions of one id, default parameters"),
            data_get("history", "/transactions/h1")
                .query("excludeContent", "true")
                .query("excludeMutations", "true")
                .note("transactions without content and mutations"),
            data_get("history", "/transactions/h1,h2")
                .query("excludeContent", "true")
                .query("effectFormat", "mendoza")
                .query("reverse", "true")
                .query("limit", "2")
                .note("two ids, mendoza effects, newest first, limit 2"),
            data_get("history", "/transactions")
                .query("fromTransaction", "")
                .query("excludeContent", "true")
                .note("the whole log from an empty fromTransaction"),
            data_get("export", "").note("export (content type)"),
        ],
    }
}

fn history_events() -> Probe {
    let v = ACTIONS_VERSION;
    let events = |id: &str, limit: &str| {
        data_get("history", &format!("/events/documents/{id}")).query("limit", limit)
    };
    Probe {
        name: "history-events",
        settles: "OQ-16 (event list per id, nextCursor, limit maximum)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, json!({"mutations": [{"create": {"_id": "drafts.e1", "_type": "post", "title": "draft"}}]}))
                .note("setup: drafts.e1")
                .setup(),
            actions(v, json!([{"actionType": "sanity.action.document.publish", "draftId": "drafts.e1", "publishedId": "e1"}]))
                .note("setup: publish e1")
                .setup(),
            mutate(v, json!({"mutations": [{"create": {"_id": "drafts.e1", "_type": "post", "title": "draft again"}}]}))
                .note("setup: drafts.e1 again")
                .setup(),
            actions(v, json!([{"actionType": "sanity.action.document.discard", "draftId": "drafts.e1"}]))
                .note("setup: discard drafts.e1")
                .setup(),
            events("e1", "100").note("the published id"),
            events("drafts.e1", "100").note("the draft id"),
            events("e1", "1").note("limit 1: the cursor"),
            events("e1", "100000").note("a very large limit"),
            events("missing", "100").note("an id that never existed"),
        ],
    }
}
