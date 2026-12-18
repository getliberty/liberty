//! Variant definitions and variant document actions (client-unit
//! `action() performs variant …`, 3): which check comes first on a missing
//! definition or document with `ifRevisionId`, a 404 or a revision mismatch
//! (OQ-33).

use serde_json::{Value, json};

use super::super::steps::{VARIANTS_VERSION, actions, create_post, create_release, doc};
use crate::oracle::probe::{Probe, Scratch};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![variant_definitions(), variant_documents()]
}

const DEFINITION: &str = "sanity.action.variant.definition";

/// The client-unit `action() performs variant definition operations` body.
fn definition_body() -> Vec<Value> {
    vec![
        json!({"actionType": format!("{DEFINITION}.create"), "variantId": "variant1", "conditions": {"locale": "en-US"}, "priority": 10, "metadata": {"title": "US English"}}),
        json!({"actionType": format!("{DEFINITION}.edit"), "variantId": "variant2", "patch": {"set": {"priority": 20}}, "ifRevisionId": "rev2"}),
        json!({"actionType": format!("{DEFINITION}.delete"), "variantId": "variant3", "ifRevisionId": "rev3"}),
    ]
}

fn variant_definitions() -> Probe {
    let v = VARIANTS_VERSION;
    let edit = |id: &str, if_rev: &str| json!([{"actionType": format!("{DEFINITION}.edit"), "variantId": id, "patch": {"set": {"priority": 20}}, "ifRevisionId": if_rev}]);
    let delete =
        |id: &str| json!([{"actionType": format!("{DEFINITION}.delete"), "variantId": id}]);
    let delete_if = |id: &str, if_rev: &str| json!([{"actionType": format!("{DEFINITION}.delete"), "variantId": id, "ifRevisionId": if_rev}]);
    Probe {
        name: "variant-definitions",
        settles: "client-unit `action() performs variant definition operations`; OQ-33",
        scratch: Scratch::Dataset,
        steps: vec![
            actions("v1", json!(definition_body())).note("client body, v1"),
            actions("vX", json!(definition_body())).note("client body, vX"),
            actions(v, json!(definition_body())).note(format!("client body, {v}")),
            actions(v, edit("variant2", "rev2")).note("edit of a missing definition with ifRevisionId"),
            actions(v, json!([{"actionType": format!("{DEFINITION}.edit"), "variantId": "variant2", "patch": {"set": {"priority": 20}}}]))
                .note("edit of a missing definition without ifRevisionId"),
            actions(v, delete_if("variant3", "rev3")).note("delete of a missing definition with ifRevisionId"),
            actions(v, delete("variant3")).note("delete of a missing definition without ifRevisionId"),
            actions(v, json!([definition_body()[0].clone()])).note("create alone"),
            actions(v, json!([definition_body()[0].clone()])).note("create again: the definition exists"),
            actions(v, edit("variant1", "wrong-revision")).note("edit of an existing definition with a wrong ifRevisionId"),
            doc(v, "_.variants.variant1").note("the definition as stored"),
            actions(v, delete("variant1")).note("delete of an existing definition"),
        ],
    }
}

const DOCUMENT: &str = "sanity.action.document.variant";

/// The client-unit `action() performs variant document operations` body;
/// `bundle` is `drafts` or a release name (the second test).
fn document_body(bundle: &str) -> Vec<Value> {
    vec![
        json!({"actionType": format!("{DOCUMENT}.create"), "publishedId": "post1", "variantId": "nb-NO", "bundleId": bundle, "document": {"_type": "post", "title": "Norwegian variant"}}),
        json!({"actionType": format!("{DOCUMENT}.create"), "publishedId": "post2", "variantId": "nb-NO", "bundleId": bundle, "baseId": "post2", "ifBaseRevisionId": "rev2"}),
        json!({"actionType": format!("{DOCUMENT}.edit"), "publishedId": "post3", "variantId": "nb-NO", "bundleId": bundle, "patch": {"set": {"title": "Updated variant"}}}),
        json!({"actionType": format!("{DOCUMENT}.delete"), "publishedId": "post4", "variantId": "nb-NO", "bundleId": bundle, "purge": true}),
        json!({"actionType": format!("{DOCUMENT}.publish"), "publishedId": "post5", "variantId": "nb-NO", "bundleId": bundle, "ifVersionRevisionId": "rev5", "ifPublishedVariantRevisionId": "rev5-published"}),
        json!({"actionType": format!("{DOCUMENT}.unpublish"), "publishedId": "post6", "variantId": "nb-NO", "bundleId": bundle}),
    ]
}

fn variant_documents() -> Probe {
    let v = VARIANTS_VERSION;
    let alone = |bundle: &str, note: &str| {
        document_body(bundle)
            .into_iter()
            .map(|action| {
                actions(v, json!([action])).note(format!("{note}: {}", action["actionType"]))
            })
            .collect::<Vec<_>>()
    };
    let mut steps = vec![
        actions("v1", json!(document_body("drafts"))).note("client body, drafts, v1"),
        actions("v1", json!(document_body("release456"))).note("client body, release456, v1"),
        actions(v, json!(document_body("drafts"))).note(format!("client body, drafts, {v}")),
    ];
    steps.extend(alone("drafts", "alone, variant and documents missing"));
    steps.push(
        actions(v, json!([{"actionType": format!("{DEFINITION}.create"), "variantId": "nb-NO", "conditions": {"locale": "nb-NO"}}]))
            .note("setup: variant nb-NO")
            .setup(),
    );
    steps.extend(alone("drafts", "alone, variant exists, documents missing"));
    steps.extend(["post1", "post2", "post3", "post4", "post5", "post6"].map(create_post));
    steps.extend(alone(
        "drafts",
        "alone, variant and published documents exist",
    ));
    steps.push(create_release("release456"));
    steps.push(
        actions(v, json!(document_body("release456"))).note("client body, release456 exists"),
    );
    Probe {
        name: "variant-documents",
        settles: "client-unit `action() performs variant document operations` (and `in a content release`); OQ-33, OQ-28",
        scratch: Scratch::Dataset,
        steps,
    }
}
