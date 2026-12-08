//! Studio's Review changes over a draft edited several times
//! (S/core/store/events/getDocumentChanges.ts, calculateDiff.ts): the
//! From document at a revision with each later transaction's
//! `effects[<id>].apply` applied in log order, as Studio applies effects
//! (without `_rev`, then at the transaction's revision: the shared
//! `apply_effect`), is the To document. A failed apply is the "unable to
//! load the changes" Studio showed for a draft edited in its own Studio.

use futures_util::TryStreamExt;
use liberty_mendoza::Patch;
use liberty_store::{HistoryPoint, ReadAccess, apply_effect};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{all, ids, lake, seq};
use crate::commit::fixture::Lake;

const DRAFT: &str = "drafts.author-16";

/// An author draft created, then edited field by field, as Studio writes.
const EDITS: &[(&str, &str, &str)] = &[
    (
        "t1",
        "u1",
        r#"[{"create":{"_id":"drafts.author-16","_type":"author","name":"Ann","bio":"x","role":"dev"}}]"#,
    ),
    (
        "t2",
        "u1",
        r#"[{"patch":{"id":"drafts.author-16","set":{"name":"Annie"}}}]"#,
    ),
    (
        "t3",
        "u1",
        r#"[{"patch":{"id":"drafts.author-16","set":{"bio":"longer text"}}}]"#,
    ),
    (
        "t4",
        "u1",
        r#"[{"patch":{"id":"drafts.author-16","unset":["role"],"set":{"age":3}}}]"#,
    ),
];

/// The draft at revision `rev`.
async fn draft_at(lake: &Lake, rev: &str) -> Value {
    let point = HistoryPoint::Revision(rev.parse().unwrap());
    let mut found = lake
        .store
        .documents_at(&lake.ds, ReadAccess::All, &ids(&[DRAFT]), &point)
        .await
        .unwrap();
    found.remove(0)
}

/// What Studio diffs to: the From document with the apply effects of the
/// transactions after `from` up to `to` (inclusive) applied in log order.
async fn replayed(lake: &Lake, from: &str, to: &str) -> Value {
    let mut request = all();
    request.ids = Some(ids(&[DRAFT]));
    request.from = Some(seq(lake, from).await);
    request.to = Some(seq(lake, to).await);
    let listed: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, request)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let mut body = draft_at(lake, from).await;
    for txn in listed.iter().filter(|txn| txn.txn.as_str() != from) {
        let effects = Value::from_slice(txn.documents[0].effects.as_bytes()).unwrap();
        let apply = effects.as_object().unwrap().get("apply").unwrap();
        let patch = Patch::from_value(apply).unwrap();
        let rev = txn.txn.as_str().parse().unwrap();
        body = apply_effect(&body, &patch, &rev)
            .unwrap_or_else(|error| panic!("{from}..{to}, {}: {error}", txn.txn));
    }
    body
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn effects_replay_from_any_revision(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, EDITS).await;
    for (from, to) in [("t1", "t2"), ("t1", "t4"), ("t2", "t4"), ("t3", "t4")] {
        assert_eq!(
            fields(&replayed(&lake, from, to).await),
            fields(&draft_at(&lake, to).await),
            "{from}..{to}"
        );
    }
}

/// `body`'s fields as `(key, JSON)`, sorted: Studio compares documents by
/// key, not by key order (`apply_effect` puts `_rev` last).
fn fields(body: &Value) -> Vec<(String, String)> {
    let mut fields: Vec<_> = body
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.as_str().to_owned(), value.to_json_string()))
        .collect();
    fields.sort();
    fields
}
