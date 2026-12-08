//! The non-vacuity prefix of a mixed history: every operation kind of
//! [`Workload::Mixed`](super::workload::Workload) once, sequentially, from
//! the setup state, in an order where each must be acknowledged with a
//! change. Deterministic (no interleaving): a history of refusals cannot
//! pass for a consistent one. It ends back at the setup state, so the
//! concurrent clients start where they always did.

use super::check::{Answer, Op};
use super::histories::{act, commit, rev_of};
use super::workload::action;
use crate::commit::fixture::Lake;

/// One prefix step: a mutation batch, a guarded `set` on a document's
/// current revision, or an action kind on a family.
enum Step {
    Mutate(&'static str),
    Guarded(&'static str),
    Act(usize, &'static str),
}

/// Kind numbers as the client's `match` and [`action`] give them.
const STEPS: [(usize, Step); 14] = [
    (0, Step::Mutate(r#"[{"patch":{"id":"b","inc":{"n":1}}}]"#)),
    (1, Step::Guarded("b")),
    (
        3,
        Step::Mutate(r#"[{"createOrReplace":{"_id":"a","_type":"t","n":0}}]"#),
    ),
    (4, Step::Mutate(r#"[{"delete":{"id":"a"}}]"#)),
    (11, Step::Act(11, "b")),
    (5, Step::Act(5, "b")),
    (9, Step::Act(9, "b")),
    (10, Step::Act(10, "b")),
    (11, Step::Act(11, "b")),
    (7, Step::Act(7, "b")),
    (6, Step::Act(6, "b")),
    (
        3,
        Step::Mutate(r#"[{"createOrReplace":{"_id":"a","_type":"t","n":0}}]"#),
    ),
    (8, Step::Act(8, "a")),
    // Back to the setup state: `drafts.a` and `b`, nothing else.
    (
        3,
        Step::Mutate(
            r#"[{"createOrReplace":{"_id":"drafts.a","_type":"t","n":0}},
                {"createOrReplace":{"_id":"b","_type":"t","n":0}},
                {"delete":{"id":"drafts.b"}}]"#,
        ),
    ),
];

/// Runs [`STEPS`] on `lake`'s first node and asserts each was acknowledged
/// with a change; returns the ops for the checker.
pub(super) async fn every_kind_once(lake: &Lake) -> Vec<Op> {
    let store = &lake.store;
    let mut ops = Vec::with_capacity(STEPS.len());
    for (n, (kind, step)) in STEPS.iter().enumerate() {
        let txn = format!("prefix-{n}");
        let op = match step {
            Step::Mutate(mutations) => Op::of(
                txn,
                None,
                commit(lake, store, &format!("prefix-{n}"), mutations).await,
            ),
            Step::Guarded(id) => {
                let rev = rev_of(lake, id)
                    .await
                    .expect("the prefix's document exists");
                let set = format!(
                    r#"[{{"patch":{{"id":"{id}","ifRevisionID":"{rev}","set":{{"by":0}}}}}}]"#
                );
                let result = commit(lake, store, &txn, &set).await;
                Op::of(txn, Some(((*id).to_owned(), rev)), result)
            }
            Step::Act(kind, base) => {
                let result = act(lake, store, &txn, action(*kind, base)).await;
                Op::of(txn, None, result)
            }
        };
        assert_eq!(
            op.answer,
            Answer::Acked,
            "prefix step {n} (kind {kind}): {op:?}"
        );
        ops.push(op);
    }
    ops
}
