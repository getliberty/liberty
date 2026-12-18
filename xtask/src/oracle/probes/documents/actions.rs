//! `/data/actions` document actions: the client-unit `action()` bodies on an
//! empty dataset, each action alone on a missing document, unknown query
//! parameters (OQ-9), the `draftId`/`versionId` field names (OQ-8), and the
//! timestamps a publish and a version create write (OQ-24), and a delete
//! whose published document is missing while its listed draft exists.

use serde_json::{Value, json};

use super::super::steps::{ACTIONS_VERSION, actions, actions_body, create_post, mutate};
use crate::oracle::probe::{Host, Http, Probe, Scratch};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![
        document_actions(),
        publish_timestamps(),
        delete_published_missing_draft_exists(),
    ]
}

/// `sanity.action.document.delete` naming a published document that does
/// not exist and a listed draft that does: does the hosted API delete the
/// draft (200), or refuse (404 naming the published id, Liberty's answer)?
/// Defined by CS56; not yet recorded.
fn delete_published_missing_draft_exists() -> Probe {
    let v = ACTIONS_VERSION;
    let draft =
        json!({"mutations": [{"create": {"_id": "drafts.post10", "_type": "post", "title": "d"}}]});
    Probe {
        name: "delete-published-missing-draft-exists",
        settles: "the delete action on a draft-only document (CS56 data-loss guard)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, draft).note("setup: drafts.post10 only").setup(),
            actions(v, json!([{"actionType": "sanity.action.document.delete", "publishedId": "post10", "includeDrafts": ["drafts.post10"]}]))
                .note("delete post10 listing its draft; post10 itself is missing"),
            Http::get(Host::Project, &format!("/{v}/data/doc/<dataset>/drafts.post10"))
                .note("is the draft still there?"),
        ],
    }
}

/// The timestamps a publish and a version create write. A fixture shows
/// every timestamp as `<time>`, so the answer is a query comparing them with
/// reference documents written in the same transactions: `refPublished`
/// beside the first published `t1`, `refDraft` beside its later draft.
fn publish_timestamps() -> Probe {
    let v = ACTIONS_VERSION;
    let compare = "{\
        \"draftLaterThanPublished\": dateTime(*[_id == \"refDraft\"][0]._createdAt) > dateTime(*[_id == \"refPublished\"][0]._createdAt),\
        \"createdAtIsPublished\": *[_id == \"t1\"][0]._createdAt == *[_id == \"refPublished\"][0]._createdAt,\
        \"createdAtIsDraft\": *[_id == \"t1\"][0]._createdAt == *[_id == \"refDraft\"][0]._createdAt,\
        \"updatedAtIsDraft\": *[_id == \"t1\"][0]._updatedAt == *[_id == \"refDraft\"][0]._updatedAt,\
        \"updatedAtAfterDraft\": dateTime(*[_id == \"t1\"][0]._updatedAt) > dateTime(*[_id == \"refDraft\"][0]._updatedAt),\
        \"versionCreatedAtIsPublished\": *[_id == \"versions.rT.t1\"][0]._createdAt == *[_id == \"t1\"][0]._createdAt,\
        \"versionUpdatedAtAfterPublished\": dateTime(*[_id == \"versions.rT.t1\"][0]._updatedAt) > dateTime(*[_id == \"t1\"][0]._updatedAt)\
    }";
    let query = |note: &str| {
        Http::get(Host::Project, &format!("/{v}/data/query/<dataset>"))
            .query("query", compare)
            .query("perspective", "raw")
            .note(note)
    };
    let pair = |a: &str, b: &str| {
        json!({"mutations": [
            {"create": {"_id": a, "_type": "post", "title": a}},
            {"create": {"_id": b, "_type": "post", "title": b}},
        ]})
    };
    Probe {
        name: "publish-timestamps",
        settles: "OQ-24 (`_createdAt`/`_updatedAt` on publish and on version create)",
        scratch: Scratch::Dataset,
        steps: vec![
            mutate(v, pair("t1", "refPublished")).note("setup: published t1 and refPublished, one transaction").setup(),
            Http::get(Host::Project, &format!("/{v}/data/doc/<dataset>/t1")).note("t1 as stored (also a pause: timestamps have whole seconds)"),
            Http::get(Host::Project, &format!("/{v}/data/doc/<dataset>/refPublished")).note("refPublished as stored (a pause)"),
            query("before the draft: the comparisons on published documents only"),
            mutate(v, pair("drafts.t1", "refDraft")).note("setup: drafts.t1 and refDraft, one transaction, later").setup(),
            actions(v, json!([{"actionType": "sanity.action.document.publish", "draftId": "drafts.t1", "publishedId": "t1"}]))
                .note("publish drafts.t1"),
            actions(v, json!([{"actionType": "sanity.action.document.version.create", "publishedId": "t1", "baseId": "t1", "versionId": "versions.rT.t1"}]))
                .note("a release version from the published t1"),
            query("after: whose _createdAt and _updatedAt t1 and its version carry (draftLaterThanPublished must be true)"),
        ],
    }
}

fn create_post1() -> Value {
    json!({"actionType": "sanity.action.document.create", "publishedId": "post1", "attributes": {"_id": "post1", "_type": "post"}, "ifExists": "fail"})
}

/// The seven actions of client-unit `action() performs multiple operations`,
/// in its order.
fn multiple() -> Vec<Value> {
    let mut all = vec![create_post1()];
    all.extend(missing_alone());
    all
}

/// The six actions of [`multiple`] that target a missing document.
fn missing_alone() -> [Value; 6] {
    [
        json!({"actionType": "sanity.action.document.replaceDraft", "publishedId": "post2", "attributes": {"_id": "post2", "_type": "post"}}),
        json!({"actionType": "sanity.action.document.edit", "draftId": "drafts.post3", "publishedId": "post3", "patch": {"set": {"count": 1}}}),
        json!({"actionType": "sanity.action.document.delete", "publishedId": "post4", "includeDrafts": ["drafts.post4"], "purge": true}),
        json!({"actionType": "sanity.action.document.discard", "draftId": "drafts.post5", "purge": true}),
        json!({"actionType": "sanity.action.document.publish", "draftId": "drafts.post6", "ifDraftRevisionId": "rev7", "publishedId": "post6", "ifPublishedRevisionId": "rev6"}),
        json!({"actionType": "sanity.action.document.unpublish", "draftId": "drafts.post7", "publishedId": "post7"}),
    ]
}

fn document_actions() -> Probe {
    let v = ACTIONS_VERSION;
    let optional = |version: &str| {
        actions_body(
            version,
            json!({"actions": [create_post1()], "transactionId": "txn1", "skipCrossDatasetReferenceValidation": true, "dryRun": true}),
        )
    };
    let mut steps = vec![
        optional("v1").note("client body with transactionId, skip flag and dryRun, v1"),
        optional(v).note(format!(
            "client body with transactionId, skip flag and dryRun, {v}"
        )),
        actions("v1", json!(multiple()))
            .note("client body of seven actions on an empty dataset, v1"),
        actions(v, json!(multiple())).note(format!(
            "client body of seven actions on an empty dataset, {v}"
        )),
    ];
    // Each action on a missing document alone, so the answer names its own failure.
    for action in missing_alone() {
        let note = format!("alone on a missing document: {}", action["actionType"]);
        steps.push(actions(v, json!([action])).note(note));
    }
    steps.extend([
        actions("v1", json!([create_post1()])).note("client body of one create, v1"),
        actions(v, json!([create_post1()])).note("the same create again: ifExists fail on an existing document"),
        actions(v, json!([{"actionType": "sanity.action.document.discard", "draftId": "drafts.post9"}]))
            .query("oracleUnknown", "1")
            .note("an unknown query parameter (OQ-9)"),
        create_post("post8"),
        actions(v, json!([{"actionType": "sanity.action.document.edit", "draftId": "drafts.post8", "publishedId": "post8", "patch": {"set": {"count": 1}}}]))
            .note("edit with draftId, published document exists (OQ-8)"),
        actions(v, json!([{"actionType": "sanity.action.document.edit", "versionId": "drafts.post8", "publishedId": "post8", "patch": {"set": {"count": 2}}}]))
            .note("edit with versionId instead of draftId (OQ-8)"),
        actions(v, json!([{"actionType": "sanity.action.document.edit", "draftId": "drafts.post8", "versionId": "drafts.post8", "publishedId": "post8", "patch": {"set": {"count": 3}}}]))
            .note("edit with both draftId and versionId (OQ-8)"),
        actions(v, json!([{"actionType": "sanity.action.document.publish", "draftId": "drafts.post8", "publishedId": "post8", "ifDraftRevisionId": "wrong-revision"}]))
            .note("publish with a wrong ifDraftRevisionId"),
    ]);
    Probe {
        name: "document-actions",
        settles: "client-unit `mutations > action()` single, multiple, optional, undefined (4); OQ-8, OQ-9",
        scratch: Scratch::Dataset,
        steps,
    }
}
