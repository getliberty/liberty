//! Building mutations and reading plans in the transaction tests.

use liberty_core::Rev;
use liberty_mutate::{
    Delete, DeleteHistory, Document, Mutation, MutationErrorKind, NewDocument, Operation, Target,
    TxnError, TxnPlan,
};
use liberty_value::Value;
use serde_json::json;

use super::memory::txn;
use crate::content_lake;
use crate::fixtures;

pub(crate) fn create(doc: &serde_json::Value) -> Mutation {
    Mutation::Create(NewDocument::from_client(fixtures::doc(doc)).unwrap())
}

pub(crate) fn create_or_replace(doc: &serde_json::Value) -> Mutation {
    Mutation::CreateOrReplace(Document::from_client(fixtures::doc(doc)).unwrap())
}

pub(crate) fn create_if_not_exists(doc: &serde_json::Value) -> Mutation {
    Mutation::CreateIfNotExists(Document::from_client(fixtures::doc(doc)).unwrap())
}

pub(crate) fn patch(raw: serde_json::Value) -> Mutation {
    Mutation::Patch(content_lake::patch(raw).into_compiled().unwrap())
}

pub(crate) fn delete(id: &str, if_revision_id: Option<&str>) -> Mutation {
    Mutation::Delete(Delete {
        target: Target::Id(id.parse().unwrap()),
        if_revision_id: if_revision_id.map(rev),
        history: DeleteHistory::Keep,
    })
}

pub(crate) fn delete_query(query: &str, params: &serde_json::Value) -> Mutation {
    let params = fixtures::doc(params).as_object().unwrap().clone();
    Mutation::Delete(Delete {
        target: Target::Query {
            query: query.to_owned(),
            params,
        },
        if_revision_id: None,
        history: DeleteHistory::Keep,
    })
}

pub(crate) fn rev(text: &str) -> Rev {
    txn(text).into()
}

/// `(id, operation)` per result.
pub(crate) fn results(plan: &TxnPlan) -> Vec<(String, Operation)> {
    plan.results()
        .map(|r| (r.id.to_string(), r.operation))
        .collect()
}

/// `(id, after as JSON)` per write.
pub(crate) fn writes(plan: &TxnPlan) -> Vec<(String, Option<serde_json::Value>)> {
    let json = |v: &Value| fixtures::json(v);
    plan.writes()
        .map(|w| (w.id.to_string(), w.after.map(json)))
        .collect()
}

pub(crate) fn doc(id: &str, kind: &str) -> serde_json::Value {
    json!({"_id": id, "_type": kind, "_rev": "r0", "_createdAt": "2020-01-01T00:00:00Z"})
}

pub(crate) fn mutation_error<E: std::fmt::Debug>(
    outcome: Result<TxnPlan<'_>, TxnError<E>>,
) -> (usize, String, MutationErrorKind) {
    match outcome {
        Err(TxnError::Mutation(error)) => {
            let id = error.id.as_ref().map_or_default(ToString::to_string);
            (error.index, id, error.kind)
        }
        other => panic!("expected a mutation error, got {other:?}"),
    }
}
