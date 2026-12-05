//! What the store needs from a plan beyond its writes: which mutation
//! touched which document, errors by mutation, a plan that outlives its
//! mutations, and a source contract planning enforces.

use liberty_core::DocumentId;
use liberty_mutate::{Operation, StoredDocument, Touched, TxnError, TxnSource, TxnView};
use liberty_value::{Object, Value};
use serde_json::json;

use super::build::{
    create, create_if_not_exists, create_or_replace, delete, delete_query, doc, patch,
};
use super::memory::{Memory, UnsupportedQuery, plan};

/// `(mutation, id, operation)` per result.
fn executed(plan: &liberty_mutate::TxnPlan) -> Vec<(usize, String, Operation)> {
    plan.results()
        .map(|r| (r.mutation, r.id.to_string(), r.operation))
        .collect()
}

/// Generated ids and query selections are named by the mutation that
/// produced them, so the store can log each mutation with its documents.
#[test]
fn results_name_the_mutation_that_touched_each_document() {
    let mut memory = Memory::with(&[doc("a", "t"), doc("b", "t")]);
    let mutations = [
        delete_query("*[_type == $type]", &json!({"type": "t"})),
        create(&json!({"_type": "t"})),
        create(&json!({"_id": "drafts.", "_type": "t"})),
        delete_query("*[_type == $type]", &json!({"type": "none"})),
        delete("a", None),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let expected = [
        (0, "a", Operation::Delete),
        (0, "b", Operation::Delete),
        (1, "gen-1", Operation::Create),
        (2, "drafts.gen-2", Operation::Create),
        (4, "a", Operation::Delete),
    ];
    assert_eq!(
        executed(&plan),
        expected.map(|(index, id, op)| (index, id.to_owned(), op))
    );
}

/// A create and a replace expose the body as that mutation wrote it
/// (system fields stamped), not as a later patch left it: the store logs
/// it so replaying the log gives the stored document. A patch, a delete
/// and a kept `createIfNotExists` write no whole body.
#[test]
fn creates_and_replaces_expose_the_body_they_wrote() {
    let mut memory = Memory::with(&[doc("old", "t")]);
    let mutations = [
        create(&json!({"_id": "new", "_type": "t", "n": 1})),
        patch(json!({"id": "new", "set": {"n": 2}})),
        create_or_replace(&json!({"_id": "old", "_type": "t", "n": 1})),
        patch(json!({"id": "old", "set": {"n": 2}})),
        create_if_not_exists(&json!({"_id": "old", "_type": "t"})),
        delete("new", None),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let field = |body: &Value, name| body.get(name).map(Value::to_json_string);
    let written: Vec<_> = plan
        .results()
        .map(|r| {
            r.written
                .map(|body| (field(body, "n"), field(body, "_createdAt")))
        })
        .collect();
    // `new` is deleted at the end: its create's stamp is read from the result.
    let created = plan.results().next().and_then(|r| r.written).unwrap();
    let created_at = field(created, "_createdAt");
    assert!(created_at.is_some(), "a create stamps _createdAt");
    let n1 = Some("1".to_owned());
    assert_eq!(
        written,
        [
            Some((n1.clone(), created_at)),
            None,
            Some((n1, Some("\"2020-01-01T00:00:00Z\"".to_owned()))),
            None,
            None,
            None,
        ]
    );
}

/// A query the source rejects fails the mutation that carries it.
#[test]
fn source_errors_carry_the_mutation_index() {
    let mut memory = Memory::default();
    let mutations = [
        create(&json!({"_id": "a", "_type": "t"})),
        delete_query("*[bogus", &json!({})),
    ];
    match plan(&mutations, &mut memory) {
        Err(TxnError::Source { index, error }) => {
            assert_eq!(index, 1);
            assert_eq!(error, UnsupportedQuery("*[bogus".to_owned()));
        }
        other => panic!("expected a source error, got {other:?}"),
    }
}

/// Wraps [`Memory`]: every selection is returned twice, and each records
/// what the view says about `a`, `b` and `z`.
struct Repeating {
    memory: Memory,
    seen: Vec<[Option<String>; 3]>,
}

impl TxnSource for Repeating {
    type Error = UnsupportedQuery;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        self.memory.document(id)
    }

    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        let describe = |id: &str| {
            view.get(&id.parse().unwrap()).map(|touched| match touched {
                Touched::Present(value) => format!(
                    "{}",
                    value.get("n").map_or(0.0, |n| { n.as_f64().unwrap() })
                ),
                Touched::Absent => "absent".to_owned(),
            })
        };
        self.seen.push(["a", "b", "z"].map(describe));
        let ids = self.memory.select(query, params, view, limit)?;
        Ok(ids.iter().chain(&ids).cloned().collect())
    }
}

/// A selection naming a document twice applies the mutation to it once;
/// the view tells the source what the transaction did by id.
#[test]
fn duplicate_selections_apply_once_and_the_view_answers_by_id() {
    let memory = Memory::with(&[doc("a", "t"), doc("b", "t")]);
    let mut source = Repeating {
        memory,
        seen: Vec::new(),
    };
    let mutations = [
        delete("a", None),
        patch(json!({"id": "b", "set": {"n": 1}})),
        patch(json!({"query": "*[_type == $type]", "params": {"type": "t"}, "inc": {"n": 1}})),
    ];
    let plan = super::memory::plan_source(&mutations, &mut source).unwrap();
    let ops: Vec<_> = plan.results().map(|r| (r.mutation, r.operation)).collect();
    assert_eq!(
        ops,
        [
            (0, Operation::Delete),
            (1, Operation::Update),
            (2, Operation::Update)
        ]
    );
    let b = plan.writes().find(|w| w.id.to_string() == "b").unwrap();
    assert_eq!(b.after.unwrap().get("n").and_then(Value::as_f64), Some(2.0));
    assert_eq!(
        source.seen,
        [[Some("absent".to_owned()), Some("1".to_owned()), None]]
    );
}

/// The plan can leave the scope of its mutations (W4 plans in a blocking
/// task and commits after it).
#[test]
fn plan_outlives_its_mutations_when_owned() {
    let mut memory = Memory::default();
    let owned = {
        let mutations = [
            create(&json!({"_id": "a", "_type": "t"})),
            create(&json!({"_type": "t"})),
        ];
        plan(&mutations, &mut memory).unwrap().into_owned()
    };
    let ids: Vec<_> = owned.results().map(|r| r.id.to_string()).collect();
    assert_eq!(ids, ["a", "gen-1"]);
    assert_eq!(owned.writes().count(), 2);
}
