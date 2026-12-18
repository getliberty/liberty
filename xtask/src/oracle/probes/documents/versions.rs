//! The `sanity.action.document.version.*` actions (client-unit
//! `createVersion()`, `discardVersion()`, `replaceVersion()`,
//! `unpublishVersion()` and the `baseId` warning cases), first with the
//! client's bodies on missing documents and releases, then on existing ones;
//! and versions written through mutate (OQ-25, OQ-28).

use serde_json::{Value, json};

use super::super::steps::{
    ACTIONS_VERSION, actions, actions_body, create_post, create_release, doc, mutate,
};
use crate::oracle::probe::{Host, Http, Probe, Scratch, Step};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![
        version_create_missing(),
        version_create_existing(),
        version_discard(),
        version_replace(),
        version_unpublish(),
        versions_through_mutate(),
    ]
}

const CREATE: &str = "sanity.action.document.version.create";

/// The client's `createVersion()` actions, with what each varies.
fn create_bodies() -> Vec<(&'static str, Value)> {
    vec![
        (
            "draft version from a document",
            json!({"actionType": CREATE, "publishedId": "pub123", "document": {"_type": "post", "title": "Draft version", "_id": "drafts.pub123"}}),
        ),
        (
            "release version from a document, release missing",
            json!({"actionType": CREATE, "publishedId": "pub123", "document": {"_type": "post", "title": "Release version", "_id": "versions.release456.pub123"}}),
        ),
        (
            "release version from a missing baseId",
            json!({"actionType": CREATE, "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": "versions.release456.targetDoc123"}),
        ),
        (
            "release version from a missing baseId with ifBaseRevisionId",
            json!({"actionType": CREATE, "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": "versions.release456.targetDoc123", "ifBaseRevisionId": "rev456"}),
        ),
        (
            "draft version from a missing baseId",
            json!({"actionType": CREATE, "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": "drafts.targetDoc123"}),
        ),
    ]
}

/// One step per body, at `version`.
fn each(version: &str, bodies: Vec<(&'static str, Value)>) -> Vec<Step> {
    bodies
        .into_iter()
        .map(|(note, action)| actions(version, json!([action])).note(format!("{note}, {version}")))
        .collect()
}

/// [`each`] at `v1`, then at [`ACTIONS_VERSION`]: the client's bodies on
/// missing documents, before and after version actions exist.
fn on_both_versions(bodies: &[(&'static str, Value)]) -> Vec<Step> {
    let mut steps = each("v1", bodies.to_vec());
    steps.extend(each(ACTIONS_VERSION, bodies.to_vec()));
    steps
}

/// A setup step that creates the draft `drafts.doc123` (no title).
fn draft_exists() -> Step {
    mutate(
        ACTIONS_VERSION,
        json!({"mutations": [{"create": {"_id": "drafts.doc123", "_type": "post"}}]}),
    )
    .note("setup: drafts.doc123 exists")
    .setup()
}

fn version_create_missing() -> Probe {
    let mut steps = each("v1", create_bodies());
    steps.push(
        actions_body("v1", json!({"actions": [create_bodies()[0].1.clone()], "skipCrossDatasetReferenceValidation": true, "dryRun": true}))
            .note("draft version with skip flag and dryRun, v1"),
    );
    steps.extend(each(ACTIONS_VERSION, create_bodies()));
    Probe {
        name: "version-create-missing",
        settles: "client-unit `createVersion()` (11) and the `baseId` warning cases (2)",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn version_create_existing() -> Probe {
    let v = ACTIONS_VERSION;
    let from_base = |version_id: &str| {
        actions(
            v,
            json!([{"actionType": CREATE, "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": version_id}]),
        )
    };
    let from_base_if = |rev: &str| {
        actions(
            v,
            json!([{"actionType": CREATE, "publishedId": "targetDoc123", "baseId": "baseDoc123", "versionId": "versions.release456.targetDoc123", "ifBaseRevisionId": rev}]),
        )
    };
    Probe {
        name: "version-create-existing",
        settles: "client-unit `createVersion()` with an existing base and release; OQ-28 (`_system` of versions)",
        scratch: Scratch::Dataset,
        steps: vec![
            create_post("baseDoc123").note("setup: published baseDoc123; its revision is <txn:1>"),
            create_release("release456"),
            from_base_if("rev456").note("from baseId with a wrong ifBaseRevisionId"),
            from_base_if("<txn:1>").note("from baseId with the right ifBaseRevisionId"),
            from_base("drafts.targetDoc123").note("draft from baseId"),
            from_base("drafts.targetDoc123").note("draft from baseId again: the draft exists"),
            actions(v, json!([create_bodies()[1].1.clone()])).note("release version from a document, release exists"),
            doc(v, "versions.release456.targetDoc123").note("the release version as stored"),
            doc(v, "drafts.targetDoc123").note("the draft as stored"),
            actions(v, json!([{"actionType": CREATE, "publishedId": "pub123", "document": {"_id": "versions.release456.other", "_type": "post"}}]))
                .note("document _id does not match publishedId"),
        ],
    }
}

fn version_discard() -> Probe {
    let discard = |id: &str, purge: bool| json!({"actionType": "sanity.action.document.version.discard", "versionId": id, "purge": purge});
    let mut steps = on_both_versions(&[
        (
            "missing draft, purge false",
            discard("drafts.doc123", false),
        ),
        (
            "missing release version, purge false",
            discard("versions.release456.doc123", false),
        ),
        ("missing draft, purge true", discard("drafts.doc123", true)),
    ]);
    steps.extend([
        draft_exists(),
        actions(ACTIONS_VERSION, json!([discard("drafts.doc123", false)])).note("existing draft, purge false"),
        create_release("release456"),
        actions(ACTIONS_VERSION, json!([{"actionType": CREATE, "publishedId": "doc123", "document": {"_id": "versions.release456.doc123", "_type": "post"}}]))
            .note("setup: versions.release456.doc123 exists")
            .setup(),
        actions(ACTIONS_VERSION, json!([discard("versions.release456.doc123", true)])).note("existing release version, purge true"),
        actions(ACTIONS_VERSION, json!([discard("doc123", false)])).note("a published id as versionId"),
    ]);
    Probe {
        name: "version-discard",
        settles: "client-unit `discardVersion()` (4)",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn version_replace() -> Probe {
    let replace = |id: &str, title: &str| json!({"actionType": "sanity.action.document.version.replace", "document": {"_type": "post", "title": title, "_id": id}});
    let mut steps = on_both_versions(&[
        (
            "missing draft",
            replace("drafts.doc123", "Only document ID"),
        ),
        (
            "missing release version",
            replace("versions.release456.doc123", "Replace Version Test"),
        ),
        (
            "missing release version of another release",
            replace("versions.release789.rel123", "Replace with Release Test"),
        ),
    ]);
    steps.extend([
        draft_exists(),
        actions(
            ACTIONS_VERSION,
            json!([replace("drafts.doc123", "Replaced")]),
        )
        .note("existing draft"),
        doc(ACTIONS_VERSION, "drafts.doc123").note("the replaced draft as stored"),
    ]);
    Probe {
        name: "version-replace",
        settles: "client-unit `replaceVersion()` (8)",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn version_unpublish() -> Probe {
    let unpublish = json!({"actionType": "sanity.action.document.version.unpublish", "versionId": "versions.release456.doc123", "publishedId": "doc123"});
    let mut steps = on_both_versions(&[("missing version and document", unpublish.clone())]);
    steps.extend([
        create_post("doc123"),
        actions(ACTIONS_VERSION, json!([unpublish.clone()])).note("published exists, release and version missing"),
        create_release("release456"),
        actions(ACTIONS_VERSION, json!([unpublish.clone()])).note("published and release exist, version missing"),
        actions(ACTIONS_VERSION, json!([{"actionType": CREATE, "publishedId": "doc123", "baseId": "doc123", "versionId": "versions.release456.doc123"}]))
            .note("setup: versions.release456.doc123 from the published document")
            .setup(),
        actions(ACTIONS_VERSION, json!([unpublish])).note("all exist"),
        doc(ACTIONS_VERSION, "versions.release456.doc123").note("the version marked for unpublish"),
    ]);
    Probe {
        name: "version-unpublish",
        settles: "client-unit `unpublishVersion()` (3)",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn versions_through_mutate() -> Probe {
    let v = ACTIONS_VERSION;
    let create = |id: &str| {
        mutate(
            v,
            json!({"mutations": [{"create": {"_id": id, "_type": "post", "title": id}}]}),
        )
        .query("returnDocuments", "true")
    };
    Probe {
        name: "versions-through-mutate",
        settles: "OQ-25 (mutate create of a version without its release), OQ-28 (server-written `_system`)",
        scratch: Scratch::Dataset,
        steps: vec![
            create("versions.rMissing.doc1").note("a version of a release that does not exist"),
            create_release("rOracle"),
            create("versions.rOracle.doc1").note("a version of an existing release"),
            create("drafts.doc2").note("a draft"),
            doc(v, "versions.rOracle.doc1").note("the version as stored"),
            doc(v, "drafts.doc2").note("the draft as stored"),
            Http::get(Host::Project, &format!("/{v}/data/query/<dataset>"))
                .query("query", "*[_id in path(\"versions.**\")]{_id, _system}")
                .query("perspective", "raw")
                .note("the versions with their _system, raw perspective"),
        ],
    }
}
