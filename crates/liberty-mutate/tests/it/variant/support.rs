//! Shared test helpers for content variant planner tests.

use std::collections::BTreeMap;

use liberty_core::{DocumentId, ReleaseId, Rev, TransactionId, VariantId};
use liberty_mutate::{CompiledPatch, Conditions, Mutation, Patch, VariantError, VariantPlanError};
use serde_json::json;

use crate::transaction::memory::{Memory, UnsupportedQuery, plan, txn};

pub(super) fn vid(s: &str) -> VariantId {
    s.parse().expect("valid variant id")
}

pub(super) fn did(s: &str) -> DocumentId {
    s.parse().expect("valid document id")
}

pub(super) fn rid(s: &str) -> ReleaseId {
    s.parse().expect("valid release id")
}

pub(super) fn rev(s: &str) -> Rev {
    TransactionId::try_from(s.to_owned())
        .expect("valid rev")
        .into()
}

pub(super) fn compile_patch(json_patch: serde_json::Value) -> CompiledPatch {
    let patch: Patch = serde_json::from_value(json_patch).expect("valid patch json");
    patch.into_compiled().expect("compiled patch")
}

pub(super) fn conds(pairs: &[(&str, &str)]) -> Conditions {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Conditions::try_from_map(map).expect("valid conditions")
}

pub(super) fn def_doc(id: &str) -> serde_json::Value {
    json!({
        "_id": format!("_.variants.{id}"),
        "_type": "system.variant",
        "name": id,
        "conditions": {"audience": "loyal"},
        "priority": 0
    })
}

pub(super) fn apply_planned(memory: &mut Memory, mutations: &[Mutation], txn_id: &str) {
    let tx = txn(txn_id);
    let planned = plan(mutations, memory).expect("planned mutations must execute cleanly");
    memory.commit(&planned, &tx);
}

pub(super) fn unwrap_variant_err(err: VariantPlanError<UnsupportedQuery>) -> VariantError {
    match err {
        VariantPlanError::Variant(inner) => inner,
        VariantPlanError::Source(src) => panic!("unexpected source error: {src:?}"),
    }
}
