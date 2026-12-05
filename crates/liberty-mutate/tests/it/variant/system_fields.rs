//! Variant document scope ID and server-written `_system` field tests.

use liberty_core::{DocumentId, VariantId};
use liberty_mutate::{
    VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate, VariantError,
    VariantPlanError, plan_variant,
};
use liberty_value::Value;
use serde_json::json;

use super::support::{apply_planned, compile_patch, def_doc, did, rid, vid};
use crate::fixtures;
use crate::transaction::memory::Memory;

fn assert_scopes_opaque_and_distinct(all: &[&str]) {
    for (i, a) in all.iter().enumerate() {
        assert_ne!(*a, "drafts");
        assert_ne!(*a, "published");
        assert!(!a.contains("french"), "scope must be opaque: {a}");
        assert!(!a.contains("german"), "scope must be opaque: {a}");
        assert!(!a.contains("spring-launch"), "scope must be opaque: {a}");
        for (j, b) in all.iter().enumerate() {
            if i != j {
                assert_ne!(a, b, "scopes at {i} and {j} collided");
            }
        }
    }
}

#[test]
fn variant_document_scope_id_is_server_generated_and_opaque() {
    let v1 = vid("french");
    let v2 = vid("german");
    let r1 = rid("spring-launch");
    let r2 = rid("winter-launch");

    let pub_scope = VariantBundle::Published
        .scope_id(&v1)
        .expect("published scope");
    let pub_scope_again = VariantBundle::Published
        .scope_id(&v1)
        .expect("stable published scope");
    let draft_scope = VariantBundle::Drafts.scope_id(&v1).expect("drafts scope");
    let rel1_scope = VariantBundle::Release(r1.clone())
        .scope_id(&v1)
        .expect("release 1 scope");
    let rel2_scope = VariantBundle::Release(r2)
        .scope_id(&v1)
        .expect("release 2 scope");
    let v2_pub_scope = VariantBundle::Published.scope_id(&v2).expect("v2 scope");

    // Stable & deterministic.
    assert_eq!(pub_scope, pub_scope_again);

    // Distinct across bundles and variants.
    assert_scopes_opaque_and_distinct(&[
        pub_scope.as_str(),
        draft_scope.as_str(),
        rel1_scope.as_str(),
        rel2_scope.as_str(),
        v2_pub_scope.as_str(),
    ]);

    // Boundary injectivity: ("ab", Release("c")) != ("a", Release("bc")).
    let s1 = VariantBundle::Release(rid("c"))
        .scope_id(&vid("ab"))
        .expect("s1");
    let s2 = VariantBundle::Release(rid("bc"))
        .scope_id(&vid("a"))
        .expect("s2");
    assert_ne!(s1, s2);

    // Full document id shape: versions.<scopeId>.<publishedId>.
    let doc_id = VariantBundle::Release(r1)
        .document_id(&did("post-1"), &v1)
        .expect("variant doc id");
    assert_eq!(doc_id.to_string(), format!("versions.{rel1_scope}.post-1"));
}

fn assert_published_system_fields(
    mem: &mut Memory,
    pub_id: &DocumentId,
    v: &VariantId,
    forged: &Value,
) -> String {
    // 1. Published bundle: bundleId omitted, draft weak ref advertised.
    let create_pub = VariantAction::Document(VariantDocumentAction::Create {
        published_id: pub_id.clone(),
        variant_id: v.clone(),
        bundle: VariantBundle::Published,
        source: VariantDocumentCreate::Document {
            document: forged.clone(),
        },
    });
    let mutations = plan_variant(&create_pub, mem).expect("create published variant");
    apply_planned(mem, &mutations, "t1");

    let pub_scope = VariantBundle::Published.scope_id(v).expect("pub scope");
    let draft_scope = VariantBundle::Drafts.scope_id(v).expect("draft scope");
    let pub_var_id = format!("versions.{pub_scope}.post-1");
    let draft_var_id = format!("versions.{draft_scope}.post-1");

    let doc = &mem.json()[&pub_var_id];
    assert_eq!(doc["_id"], pub_var_id);
    assert_eq!(doc["title"], "Bonjour");
    assert_eq!(doc["_rev"], "t1");
    assert_eq!(
        doc["_system"]["group"],
        json!({"_ref": "post-1", "_weak": true})
    );
    assert_eq!(doc["_system"]["scopeId"], pub_scope.as_str());
    assert!(doc["_system"].get("bundleId").is_none());
    assert!(doc["_system"].get("delete").is_none());
    assert_eq!(
        doc["_system"]["draft"],
        json!({"_ref": draft_var_id, "_weak": true})
    );
    // Matches `@sanity/types` DocumentSystem: `{_key, _ref}` (strong ref, no `_type`).
    assert_eq!(
        doc["_system"]["variants"],
        json!([{"_key": "fr", "_ref": "_.variants.fr"}])
    );
    draft_var_id
}

fn assert_draft_and_release_system_fields(
    mem: &mut Memory,
    pub_id: &DocumentId,
    v: &VariantId,
    forged: &Value,
    draft_var_id: &str,
) {
    // 2. Drafts bundle: bundleId = "drafts", no draft ref, no release ref.
    let draft_scope = VariantBundle::Drafts.scope_id(v).expect("draft scope");
    let create_draft = VariantAction::Document(VariantDocumentAction::Create {
        published_id: pub_id.clone(),
        variant_id: v.clone(),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: forged.clone(),
        },
    });
    let mutations = plan_variant(&create_draft, mem).expect("create draft variant");
    apply_planned(mem, &mutations, "t2");
    let draft_doc = &mem.json()[draft_var_id];
    assert_eq!(draft_doc["_system"]["bundleId"], "drafts");
    assert_eq!(draft_doc["_system"]["scopeId"], draft_scope.as_str());
    assert!(draft_doc["_system"].get("draft").is_none());
    assert!(draft_doc["_system"].get("release").is_none());

    // 3. Release bundle: bundleId = "r1", release weak ref set.
    let rel = rid("r1");
    let create_rel = VariantAction::Document(VariantDocumentAction::Create {
        published_id: pub_id.clone(),
        variant_id: v.clone(),
        bundle: VariantBundle::Release(rel.clone()),
        source: VariantDocumentCreate::Document {
            document: forged.clone(),
        },
    });
    let mutations = plan_variant(&create_rel, mem).expect("create release variant");
    apply_planned(mem, &mutations, "t3");
    let rel_scope = VariantBundle::Release(rel).scope_id(v).expect("rel scope");
    let rel_var_id = format!("versions.{rel_scope}.post-1");
    let rel_doc = &mem.json()[&rel_var_id];
    assert_eq!(rel_doc["_system"]["bundleId"], "r1");
    assert_eq!(
        rel_doc["_system"]["release"],
        json!({"_ref": "_.releases.r1", "_weak": true})
    );
    assert!(rel_doc["_system"].get("draft").is_none());
}

fn assert_patch_system_guards(
    mem: &mut Memory,
    pub_id: DocumentId,
    v: VariantId,
    draft_var_id: &str,
) {
    // 4. Editing `_system` directly or via root recursive/constraint paths is forbidden.
    for forbidden_path in [
        "_system",
        "_system.bundleId",
        "_id",
        "..bundleId",
        "..variants",
        r#"[_type=="article"]._system"#,
    ] {
        let spoof_edit = VariantAction::Document(VariantDocumentAction::Edit {
            published_id: pub_id.clone(),
            variant_id: v.clone(),
            bundle: VariantBundle::Drafts,
            patch: compile_patch(json!({"id": "post-1", "set": {forbidden_path: "evil"}})),
        });
        assert!(
            matches!(
                plan_variant(&spoof_edit, mem),
                Err(VariantPlanError::Variant(
                    VariantError::InvalidPatchPath { .. }
                ))
            ),
            "path {forbidden_path:?} must be rejected"
        );
    }

    // 5. Sub-path recursive descent under a user attribute (`body..text`) remains allowed.
    let nested_recursive = VariantAction::Document(VariantDocumentAction::Edit {
        published_id: pub_id,
        variant_id: v,
        bundle: VariantBundle::Drafts,
        patch: compile_patch(json!({"id": "post-1", "set": {"body..text": "bonjour"}})),
    });
    let mutations = plan_variant(&nested_recursive, mem).expect("body..text is valid");
    apply_planned(mem, &mutations, "t4");
    assert_eq!(mem.json()[draft_var_id]["body"][0]["text"], "bonjour");
}

#[test]
fn variant_document_system_fields_are_server_written() {
    let mut mem = Memory::with(&[def_doc("fr")]);
    let pub_id = did("post-1");
    let v = vid("fr");

    // Client tries to spoof `_id`, `_system`, `_rev`, and passes a valid `_updatedAt`.
    let forged = fixtures::doc(&json!({
        "_id": "post-1",
        "_type": "article",
        "_rev": "forged-rev",
        "_updatedAt": "1999-01-01T00:00:00Z",
        "_system": {
            "bundleId": "forged-bundle",
            "scopeId": "forged-scope",
            "group": {"_ref": "other-doc", "_weak": true},
            "variants": [{"_key": "x", "_ref": "_.variants.evil"}],
            "delete": true
        },
        "title": "Bonjour",
        "body": [{"text": "hello"}]
    }));

    let draft_var_id = assert_published_system_fields(&mut mem, &pub_id, &v, &forged);
    assert_draft_and_release_system_fields(&mut mem, &pub_id, &v, &forged, &draft_var_id);
    assert_patch_system_guards(&mut mem, pub_id, v, &draft_var_id);
}
