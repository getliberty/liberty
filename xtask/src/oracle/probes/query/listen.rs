//! Listener filter evaluation context: what `identity()`, `sanity::projectId()`
//! and `sanity::dataset()` return in `/data/listen` filters.

use serde_json::json;

use crate::oracle::probe::{Host, Http, Probe, Scratch};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![eval_context()]
}

/// What `identity()`, `sanity::projectId()` and `sanity::dataset()` return in
/// `/data/listen` filters (each function isolated in its own stream + sentinel).
fn eval_context() -> Probe {
    let mutate_path = "/v2025-02-19/data/mutate/<dataset>";
    let listen = |query: &str, ids: &[&str], sentinel: &str, note: &str| {
        let mut bodies: Vec<_> = ids
            .iter()
            .map(|id| json!({"mutations": [{"createOrReplace": {"_id": id, "_type": "post"}}]}))
            .collect();
        bodies
            .push(json!({"mutations": [{"createOrReplace": {"_id": sentinel, "_type": "post"}}]}));
        Http::get(Host::Project, "/v2025-02-19/data/listen/<dataset>")
            .accept("text/event-stream")
            .query("query", query)
            .query("includeResult", "false")
            .trigger(mutate_path, bodies, sentinel)
            .note(note)
    };
    Probe {
        name: "listen-eval-context",
        settles: "2026-12-18-one-evaluation-context (identity() and sanity::* in listener filters)",
        scratch: Scratch::Dataset,
        steps: vec![
            listen(
                "*[_id == \"s-id\" || (_id == \"l-id-null\" && identity() == null) || (_id == \"l-id-user\" && identity() == \"<userId>\") || (_id == \"l-id-session\" && identity() == \"<sessionId>\") || (_id == \"l-id-anon\" && identity() == \"<anonymous>\") || (_id == \"l-id-nonnull\" && identity() != null)]",
                &[
                    "l-id-null",
                    "l-id-user",
                    "l-id-session",
                    "l-id-anon",
                    "l-id-nonnull",
                ],
                "s-id",
                "listen filter: identity()",
            ),
            listen(
                "*[_id == \"s-proj\" || (_id == \"l-proj-match\" && sanity::projectId() == \"<projectId>\") || (_id == \"l-proj-null\" && sanity::projectId() == null)]",
                &["l-proj-match", "l-proj-null"],
                "s-proj",
                "listen filter: sanity::projectId()",
            ),
            listen(
                "*[_id == \"s-ds\" || (_id == \"l-ds-match\" && sanity::dataset() == \"<dataset>\") || (_id == \"l-ds-null\" && sanity::dataset() == null)]",
                &["l-ds-match", "l-ds-null"],
                "s-ds",
                "listen filter: sanity::dataset()",
            ),
        ],
    }
}
