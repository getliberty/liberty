//! Shared helpers for store content-variant commit integration tests.

use liberty_core::{EvaluationMemory, api_version};
use liberty_mutate::{ArrayKeys, Patch, VariantAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DatasetHandle, FetchRequest, Fetched,
    ReadAccess, RequestedId, Store, VariantBatch,
};
use liberty_value::Value;
use serde_json::json;

pub(super) fn req(txn: &str, actions: Vec<VariantAction>) -> CommitRequest {
    CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new("u1"),
        body: CommitBody::Variant(VariantBatch::new(actions)),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 8, 18),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: liberty_store::WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    }
}

pub(super) fn compile_patch(
    id: &str,
    json_patch: &serde_json::Value,
) -> liberty_mutate::CompiledPatch {
    let mut obj = json_patch.as_object().unwrap().clone();
    obj.insert("id".to_owned(), json!(id));
    serde_json::from_value::<Patch>(serde_json::Value::Object(obj))
        .unwrap()
        .into_compiled()
        .unwrap()
}

pub(super) async fn read_doc(store: &Store, ds: &DatasetHandle, id: &str) -> Option<Value> {
    let fetched = store
        .fetch_in(
            &ds.scope,
            &FetchRequest {
                ids: vec![RequestedId::parse(id)],
                include_all_versions: true,
            },
            |_| ReadAccess::All,
        )
        .await
        .unwrap();
    fetched.into_iter().find_map(|item| match item {
        Fetched::Found { body, .. } => Some(body.as_json().parse::<Value>().unwrap()),
        Fetched::Omitted { .. } => None,
    })
}
