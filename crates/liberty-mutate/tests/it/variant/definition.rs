//! Variant definition create, edit, priority, and delete tests.

use liberty_mutate::{
    Conditions, DeleteHistory, Mutation, Target, VariantAction, VariantError, VariantPlanError,
    plan_variant,
};
use liberty_value::MAX_SAFE_INTEGER;
use serde_json::json;

use super::support::{
    apply_planned, compile_patch, conds, def_doc, did, rev, unwrap_variant_err, vid,
};
use crate::fixtures;
use crate::transaction::memory::Memory;

#[test]
fn definition_create_writes_system_variant() {
    let mut mem = Memory::default();
    let action = VariantAction::DefinitionCreate {
        id: vid("Ab12cd34"),
        conditions: conds(&[("audience", "loyal"), ("locale", "en-US")]),
        priority: 10,
        metadata: Some(fixtures::doc(&json!({"title": "Loyal customers"}))),
    };

    let mutations = plan_variant(&action, &mut mem).expect("create should plan");
    assert_eq!(mutations.len(), 1);
    assert!(matches!(&mutations[0], Mutation::Create(_)));

    apply_planned(&mut mem, &mutations, "t1");
    let stored = &mem.json()["_.variants.Ab12cd34"];
    assert_eq!(stored["_id"], "_.variants.Ab12cd34");
    assert_eq!(stored["_type"], "system.variant");
    assert_eq!(stored["name"], "Ab12cd34");
    assert_eq!(
        stored["conditions"],
        json!({"audience": "loyal", "locale": "en-US"})
    );
    assert_eq!(stored["priority"], 10);
    assert_eq!(stored["metadata"], json!({"title": "Loyal customers"}));
}

#[test]
fn definition_create_existing_fails() {
    let mut mem = Memory::with(&[def_doc("Ab12cd34")]);
    let action = VariantAction::DefinitionCreate {
        id: vid("Ab12cd34"),
        conditions: Conditions::empty(),
        priority: 0,
        metadata: None,
    };

    let err = unwrap_variant_err(plan_variant(&action, &mut mem).expect_err("duplicate must fail"));
    assert!(matches!(err, VariantError::AlreadyExists { id } if id == did("_.variants.Ab12cd34")));
}

#[test]
fn priority_defaults_to_zero() {
    let mut mem = Memory::default();
    let action = VariantAction::definition_create(
        vid("default-prio"),
        conds(&[("audience", "new")]),
        None,
        None,
    );
    let mutations = plan_variant(&action, &mut mem).expect("default priority create");
    apply_planned(&mut mem, &mutations, "t1");
    assert_eq!(mem.json()["_.variants.default-prio"]["priority"], 0);
    assert!(
        mem.json()["_.variants.default-prio"]
            .get("metadata")
            .is_none()
    );

    // Out-of-safe-integer priority is rejected cleanly.
    for extreme in [MAX_SAFE_INTEGER + 1, -MAX_SAFE_INTEGER - 1] {
        let bad = VariantAction::DefinitionCreate {
            id: vid("unsafe-prio"),
            conditions: Conditions::empty(),
            priority: extreme,
            metadata: None,
        };
        let err = unwrap_variant_err(plan_variant(&bad, &mut mem).expect_err("unsafe priority"));
        assert!(matches!(
            err,
            VariantError::InvalidDefinitionField {
                field: "priority",
                ..
            }
        ));
    }
}

fn assert_definition_edit_immutable_paths_rejected(mem: &mut Memory) {
    for bad_patch in [
        json!({"id": "_.variants.v1", "set": {"_type": "other"}}),
        json!({"id": "_.variants.v1", "set": {"name": "renamed"}}),
        json!({"id": "_.variants.v1", "set": {"_id": "_.variants.v2"}}),
        json!({"id": "_.variants.v1", "set": {"_createdAt": "2020-01-01T00:00:00Z"}}),
        json!({"id": "_.variants.v1", "set": {"priority.nested": 1}}),
        json!({"id": "_.variants.v1", "set": {"extra": "nope"}}),
        json!({"id": "_.variants.v1", "set": {"..title": "nope"}}),
        json!({"id": "_.variants.v1", "unset": ["name"]}),
    ] {
        let action = VariantAction::DefinitionEdit {
            id: vid("v1"),
            patch: compile_patch(bad_patch.clone()),
            if_revision: Some(rev("r0")),
        };
        assert!(
            matches!(
                plan_variant(&action, mem),
                Err(VariantPlanError::Variant(
                    VariantError::InvalidPatchPath { .. }
                ))
            ),
            "expected InvalidPatchPath for {bad_patch}"
        );
    }
}

fn assert_definition_edit_invalid_post_patch_fields_rejected(mem: &mut Memory) {
    let bad_cond_key = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({"id": "_.variants.v1", "set": {"conditions._secret": "x"}})),
        if_revision: None,
    };
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_cond_key, mem).expect_err("reserved key")),
        VariantError::InvalidConditionKey { key } if key == "_secret"
    ));

    let bad_cond_val = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({"id": "_.variants.v1", "set": {"conditions.audience": ""}})),
        if_revision: None,
    };
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_cond_val, mem).expect_err("empty value")),
        VariantError::EmptyConditionValue { key } if key == "audience"
    ));

    let bad_prio = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({"id": "_.variants.v1", "set": {"priority": "high"}})),
        if_revision: None,
    };
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_prio, mem).expect_err("bad priority")),
        VariantError::InvalidDefinitionField {
            field: "priority",
            ..
        }
    ));
}

fn assert_definition_edit_updates_and_unsets_metadata(mem: &mut Memory) {
    let good = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({
            "id": "_.variants.v1",
            "set": {
                "conditions": {"audience": "vip", "locale": "fr"},
                "priority": 25,
                "metadata.title": "VIP FR"
            }
        })),
        if_revision: Some(rev("r0")),
    };
    let mutations = plan_variant(&good, mem).expect("valid edit");
    assert_eq!(mutations.len(), 1);
    assert!(matches!(&mutations[0], Mutation::Patch(_)));
    apply_planned(mem, &mutations, "t1");

    let stored = &mem.json()["_.variants.v1"];
    assert_eq!(stored["priority"], 25);
    assert_eq!(
        stored["conditions"],
        json!({"audience": "vip", "locale": "fr"})
    );
    assert_eq!(stored["metadata"], json!({"title": "VIP FR"}));

    // Unsetting optional metadata is allowed.
    let unset_meta = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({"id": "_.variants.v1", "unset": ["metadata"]})),
        if_revision: Some(rev("t1")),
    };
    let mutations = plan_variant(&unset_meta, mem).expect("unset metadata");
    apply_planned(mem, &mutations, "t2");
    assert!(mem.json()["_.variants.v1"].get("metadata").is_none());
}

#[test]
fn definition_edit_if_revision() {
    let mut mem = Memory::with(&[def_doc("v1")]);

    // Revision mismatch rejected with document id context.
    let bad_rev = VariantAction::DefinitionEdit {
        id: vid("v1"),
        patch: compile_patch(json!({"id": "_.variants.v1", "set": {"priority": 5}})),
        if_revision: Some(rev("wrong-rev")),
    };
    let err = unwrap_variant_err(plan_variant(&bad_rev, &mut mem).expect_err("wrong rev"));
    assert!(matches!(err, VariantError::RevisionMismatch { id, .. } if id == did("_.variants.v1")));

    // Missing definition is NotFound with document id context.
    let missing = VariantAction::DefinitionEdit {
        id: vid("missing"),
        patch: compile_patch(json!({"id": "_.variants.missing", "set": {"priority": 5}})),
        if_revision: Some(rev("r0")),
    };
    let err = unwrap_variant_err(plan_variant(&missing, &mut mem).expect_err("missing def"));
    assert!(matches!(err, VariantError::NotFound { id } if id == did("_.variants.missing")));

    // Immutable paths rejected.
    assert_definition_edit_immutable_paths_rejected(&mut mem);
    // Invalid post-patch conditions or field types rejected.
    assert_definition_edit_invalid_post_patch_fields_rejected(&mut mem);
    // Matching revision and mutable paths succeed (including unset metadata).
    assert_definition_edit_updates_and_unsets_metadata(&mut mem);
}

#[test]
fn definition_delete() {
    let mut mem = Memory::with(&[def_doc("v1")]);

    let wrong = VariantAction::DefinitionDelete {
        id: vid("v1"),
        if_revision: Some(rev("wrong")),
    };
    assert!(matches!(
        unwrap_variant_err(plan_variant(&wrong, &mut mem).expect_err("rev mismatch")),
        VariantError::RevisionMismatch { id, .. } if id == did("_.variants.v1")
    ));

    let ok = VariantAction::DefinitionDelete {
        id: vid("v1"),
        if_revision: Some(rev("r0")),
    };
    let mutations = plan_variant(&ok, &mut mem).expect("delete succeeds");
    assert_eq!(mutations.len(), 1);
    match &mutations[0] {
        Mutation::Delete(del) => {
            assert!(matches!(&del.target, Target::Id(id) if id == &did("_.variants.v1")));
            assert_eq!(del.if_revision_id, Some(rev("r0")));
            assert_eq!(del.history, DeleteHistory::Keep);
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    apply_planned(&mut mem, &mutations, "t1");
    assert!(!mem.docs.contains_key("_.variants.v1"));
}

#[test]
fn definition_delete_missing_is_not_found() {
    let mut mem = Memory::default();
    for if_rev in [None, Some(rev("r0"))] {
        let action = VariantAction::DefinitionDelete {
            id: vid("ghost"),
            if_revision: if_rev,
        };
        let err = unwrap_variant_err(plan_variant(&action, &mut mem).expect_err("missing def"));
        assert!(matches!(&err, VariantError::NotFound { id } if id == &did("_.variants.ghost")));
        assert!(
            err.to_string().contains("was not found"),
            "WP §5.5 requires 'was not found' in Display, got: {err}"
        );
    }
}
