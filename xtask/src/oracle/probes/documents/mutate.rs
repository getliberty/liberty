//! `/data/mutate`: patches of missing documents (client-unit `patch ops` and
//! the resource client's `mutate:` cases), revision checks and conflict
//! bodies (OQ-5, OQ-19), result shapes and options (OQ-1 to OQ-4), and a
//! missing dataset (OQ-14), and where `diffMatchPatch` runs within one
//! patch (OQ-6).

use serde_json::json;

use super::super::steps::{ACTIONS_VERSION, VERSIONS, doc, mutate};
use crate::oracle::probe::{Host, Http, Probe, Scratch, Step};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![
        patch_missing_document(),
        revision_checks(),
        results_and_options(),
        missing_dataset(),
        diff_match_patch_order(),
        mutate_selection_context(),
    ]
}

/// One patch with `diffMatchPatch` (`abc` to `abd`) beside another
/// operation on the same field, on a fresh document each time; the returned
/// document shows which ran first.
fn diff_match_patch_order() -> Probe {
    let dmp = json!({"title": "@@ -1,3 +1,3 @@\n ab\n-c\n+d\n"});
    let step = |id: &str,
                create: serde_json::Value,
                other: Option<(&str, serde_json::Value)>,
                note: &str| {
        let mut patch = json!({"id": id, "diffMatchPatch": dmp});
        if let Some((operation, value)) = other {
            patch[operation] = value;
        }
        mutate(
            ACTIONS_VERSION,
            json!({"mutations": [{"createOrReplace": create}, {"patch": patch}]}),
        )
        .query("returnDocuments", "true")
        .note(note)
    };
    let titled = |id: &str| json!({"_id": id, "_type": "post", "title": "abc"});
    Probe {
        name: "diff-match-patch-order",
        settles: "OQ-6 (where `diffMatchPatch` falls in the execution order of one patch)",
        scratch: Scratch::Dataset,
        steps: vec![
            step("d1", titled("d1"), None, "diffMatchPatch alone on abc: abd"),
            step(
                "d2",
                titled("d2"),
                Some(("set", json!({"title": "abc!"}))),
                "with set abc!: abd! if after set, abc! if before",
            ),
            step(
                "d3",
                json!({"_id": "d3", "_type": "post"}),
                Some(("setIfMissing", json!({"title": "abc"}))),
                "with setIfMissing abc on a missing title: abd if after",
            ),
            step(
                "d4",
                titled("d4"),
                Some(("unset", json!(["title"]))),
                "with unset title: what diffMatchPatch does to a field unset first",
            ),
        ],
    }
}

/// The resource client's path: `/projects/<p>/datasets/<d>/mutate` on the
/// global host.
fn resource_mutate(version: &str, body: serde_json::Value) -> Http {
    Http::post(
        Host::Global,
        &format!("/{version}/projects/<projectId>/datasets/<dataset>/mutate"),
        body,
    )
    .query("returnIds", "true")
    .query("visibility", "sync")
}

fn patch_missing_document() -> Probe {
    let patch = json!({"mutations": [{"patch": {"id": "abc123", "inc": {"count": 1}, "set": {"visited": true}}}]});
    let resource_patch =
        json!({"mutations": [{"patch": {"id": "mooblah", "set": {"name": "tada"}}}]});
    let transaction = json!({"mutations": [
        {"patch": {"id": "foo", "set": {"bar": 123}}},
        {"createIfNotExists": {"_id": "123", "_type": "baz"}},
    ]});
    let mut steps: Vec<Step> = VERSIONS
        .iter()
        .map(|v| mutate(v, patch.clone()).note(format!("patch of a missing document, {v}")))
        .collect();
    steps.push(
        mutate("v1", patch)
            .query("returnDocuments", "true")
            .note("patch of a missing document with returnDocuments, v1"),
    );
    for v in VERSIONS {
        steps.push(
            resource_mutate(v, resource_patch.clone())
                .query("returnDocuments", "true")
                .note(format!("resource path: patch of a missing document, {v}")),
        );
    }
    steps.push(
        resource_mutate("v1", transaction.clone())
            .note("resource path: patch of a missing document, then createIfNotExists, v1"),
    );
    steps.push(doc("v1", "123").note("was the transaction's createIfNotExists applied?"));
    steps.push(
        mutate("vX", transaction)
            .note("data path: the same transaction again, vX (123 may exist now)"),
    );
    Probe {
        name: "patch-missing-document",
        settles: "client-unit `patch ops` (7) and resource `mutate: patch`/`mutate: transaction` (8); OQ-5",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn revision_checks() -> Probe {
    let v = ACTIONS_VERSION;
    let patch_if = |rev: &str| json!({"mutations": [{"patch": {"id": "abc123", "ifRevisionID": rev, "set": {"visited": true}}}]});
    Probe {
        name: "mutate-revision-checks",
        settles: "OQ-5 (status of a revision mismatch), OQ-19 (409 body layout)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, json!({"mutations": [{"create": {"_id": "abc123", "_type": "counter", "count": 0}}]}))
                .note("setup: abc123 exists; its revision is <txn:1>")
                .setup(),
            mutate(v, patch_if("wrong-revision")).note("patch with a wrong ifRevisionID"),
            mutate(v, patch_if("<txn:1>")).note("patch with the right ifRevisionID"),
            mutate("v1", patch_if("wrong-revision")).note("patch with a wrong ifRevisionID, v1"),
            mutate(v, json!({"mutations": [{"create": {"_id": "abc123", "_type": "counter"}}]}))
                .note("create of an existing document"),
            mutate(v, json!({"mutations": [
                {"create": {"_id": "fresh1", "_type": "counter"}},
                {"create": {"_id": "abc123", "_type": "counter"}},
            ]}))
            .note("a two-mutation transaction whose second item conflicts"),
            mutate(v, json!({"mutations": [{"delete": {"id": "missing1"}}]}))
                .note("delete of a missing document"),
            mutate(v, json!({"mutations": [{"patch": {"id": "drafts.abc123", "set": {"a": 1}}}]}))
                .note("patch of a missing draft whose published document exists"),
        ],
    }
}

fn results_and_options() -> Probe {
    let v = ACTIONS_VERSION;
    let doc_body = |id: &str| json!({"_id": id, "_type": "post", "title": id});
    Probe {
        name: "mutate-results-and-options",
        settles: "OQ-1 (results ids and operations), OQ-2 (cross-dataset flag spelling), OQ-3 (dryRun), OQ-4 (transactionId)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, json!({"mutations": [{"create": doc_body("r1")}]})).note("create"),
            mutate(v, json!({"mutations": [{"createOrReplace": doc_body("r1")}]}))
                .note("createOrReplace of an existing document"),
            mutate(v, json!({"mutations": [{"createIfNotExists": doc_body("r1")}]}))
                .note("createIfNotExists of an existing document"),
            mutate(v, json!({"mutations": [{"patch": {"id": "r1", "set": {"title": "x"}}}]}))
                .query("returnDocuments", "true")
                .note("patch with returnDocuments"),
            mutate(v, json!({"mutations": [{"delete": {"id": "r1"}}]})).note("delete"),
            mutate(v, json!({"mutations": [{"create": doc_body("r2")}]}))
                .query("dryRun", "true")
                .note("dryRun as a query parameter"),
            doc(v, "r2").note("did the query-parameter dryRun write?"),
            mutate(v, json!({"mutations": [{"create": doc_body("r3")}], "dryRun": true}))
                .note("dryRun in the body"),
            doc(v, "r3").note("did the body dryRun write?"),
            mutate(v, json!({"mutations": [{"create": doc_body("r4")}], "transactionId": "oracle-body-txn"}))
                .note("transactionId in the body"),
            mutate(v, json!({"mutations": [{"create": doc_body("r5")}]}))
                .query("transactionId", "oracle-query-txn")
                .note("transactionId as a query parameter"),
            mutate(v, json!({"mutations": [{"create": doc_body("r6")}], "transactionId": "oracle-body-txn"}))
                .note("a transactionId already used"),
            mutate(v, json!({"mutations": [{"create": doc_body("r7")}]}))
                .query("skipCrossDatasetReferenceValidation", "true")
                .note("skipCrossDatasetReferenceValidation (the client's spelling)"),
            mutate(v, json!({"mutations": [{"create": doc_body("r8")}]}))
                .query("skipCrossDatasetReferencesValidation", "true")
                .note("skipCrossDatasetReferencesValidation (the docs' spelling)"),
        ],
    }
}

fn missing_dataset() -> Probe {
    let v = ACTIONS_VERSION;
    Probe {
        name: "missing-dataset",
        settles: "OQ-14 (404 body for a missing dataset on query, doc and mutate)",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::get(Host::Project, &format!("/{v}/data/query/<dataset>-missing"))
                .query("query", "*")
                .note("query"),
            Http::get(Host::Project, &format!("/{v}/data/doc/<dataset>-missing/a"))
                .note("doc"),
            Http::post(
                Host::Project,
                &format!("/{v}/data/mutate/<dataset>-missing"),
                json!({"mutations": [{"create": {"_id": "a", "_type": "post"}}]}),
            )
            .note("mutate"),
            Http::post(
                Host::Project,
                &format!("/{v}/data/actions/<dataset>-missing"),
                json!({"actions": [{"actionType": "sanity.action.document.discard", "draftId": "drafts.a"}]}),
            )
            .note("actions"),
        ],
    }
}

/// What `identity()`, `sanity::projectId()` and `sanity::dataset()` return in
/// mutation selections (`patch` and `delete` by `query`), beside a `/data/query`
/// baseline for the same token.
fn mutate_selection_context() -> Probe {
    let v = ACTIONS_VERSION;
    let seed: Vec<_> = (1..=10)
        .map(|i| json!({"create": {"_id": format!("m{i}"), "_type": "post", "tag": "init"}}))
        .collect();
    let patch_q = |query: &str, note: &str| {
        mutate(
            v,
            json!({"mutations": [{"patch": {"query": query, "set": {"matched": true}}}]}),
        )
        .note(note)
    };
    Probe {
        name: "mutate-selection-context",
        settles: "2026-12-18-one-evaluation-context (identity() and sanity::* in mutation selections)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, json!({"mutations": seed}))
                .note("setup: m1..m10")
                .setup(),
            Http::get(Host::Project, &format!("/{v}/data/query/<dataset>"))
                .query(
                    "query",
                    "{\"identity\": identity(), \"projectId\": sanity::projectId(), \"dataset\": sanity::dataset()}",
                )
                .note("baseline /data/query: identity() and sanity::* for this token"),
            patch_q("*[_id == \"m1\" && identity() == null]", "patch query: identity() == null"),
            patch_q("*[_id == \"m2\" && identity() == \"<userId>\"]", "patch query: identity() == <userId>"),
            patch_q("*[_id == \"m3\" && identity() == \"<sessionId>\"]", "patch query: identity() == <sessionId>"),
            patch_q("*[_id == \"m4\" && identity() == \"<anonymous>\"]", "patch query: identity() == <anonymous>"),
            patch_q("*[_id == \"m5\" && identity() != null]", "patch query: identity() != null"),
            patch_q("*[_id == \"m6\" && sanity::projectId() == \"<projectId>\"]", "patch query: sanity::projectId() == <projectId>"),
            patch_q("*[_id == \"m7\" && sanity::projectId() == null]", "patch query: sanity::projectId() == null"),
            patch_q("*[_id == \"m8\" && sanity::dataset() == \"<dataset>\"]", "patch query: sanity::dataset() == <dataset>"),
            patch_q("*[_id == \"m9\" && sanity::dataset() == null]", "patch query: sanity::dataset() == null"),
            mutate(
                v,
                json!({"mutations": [{"delete": {"query": "*[_id == \"m10\" && identity() != null && sanity::projectId() == \"<projectId>\" && sanity::dataset() == \"<dataset>\"]"}}]}),
            )
            .note("delete query: identity() and sanity::*"),
        ],
    }
}
