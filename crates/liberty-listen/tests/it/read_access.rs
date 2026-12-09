//! `ReadAccess::Granted(ReadGrant)` reaches every read path (M5-F1):
//! query (`Store::open_source`), doc (`Store::fetch_in`), listen (`Hub`),
//! and history (`documents_at`, `history_transactions`, `document_events`).

use std::num::NonZeroUsize;
use std::time::Duration;

use futures_util::TryStreamExt;
use liberty_core::{DocumentId, EvaluationMemory, Perspective, Rev, TransactionId};
use liberty_groq::{DateTime, EvalContext, evaluate, parse};
use liberty_store::{
    EventsRequest, FetchRequest, Fetched, HistoryPoint, OmitReason, ReadAccess, ReadGrant,
    RequestedId, TransactionsRequest,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, events, quiet, sequenced};

async fn query_ids(lake: &Lake, access: ReadAccess) -> Vec<String> {
    let source = lake
        .store
        .open_source(
            &lake.ds.scope,
            &Perspective::Raw,
            EvaluationMemory::DEFAULT,
            |_| access,
        )
        .await
        .unwrap();
    tokio::task::spawn_blocking(move || {
        let expr = parse("* | order(_id)").unwrap();
        let ctx = EvalContext::new(DateTime::from_millis(0).unwrap());
        let value = evaluate(&expr, &source, &ctx).unwrap();
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| {
                doc.as_object()
                    .unwrap()
                    .get("_id")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    })
    .await
    .unwrap()
}

async fn check_history_paths(lake: &Lake, allow: &ReadAccess, deny: &ReadAccess) {
    let ids: Vec<DocumentId> = vec!["a".parse().unwrap(), "drafts.a".parse().unwrap()];
    let point = HistoryPoint::Revision(Rev::from("t1".parse::<TransactionId>().unwrap()));
    let allowed_docs = lake
        .store
        .documents_at(&lake.ds, allow.clone(), &ids, &point)
        .await
        .unwrap();
    assert_eq!(allowed_docs.len(), 2);
    let denied_docs = lake
        .store
        .documents_at(&lake.ds, deny.clone(), &ids, &point)
        .await
        .unwrap();
    assert!(denied_docs.is_empty());

    let txns_req = || TransactionsRequest {
        ids: None,
        identified_only: false,
        authors: None,
        from: None,
        to: None,
        from_time: None,
        to_time: None,
        reverse: false,
        limit: None,
        mutations: false,
    };
    let allowed_txns: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, allow.clone(), txns_req())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(allowed_txns.len(), 1);
    let denied_txns: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, deny.clone(), txns_req())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(denied_txns.len(), 0);

    let ev_req = EventsRequest {
        id: "a".parse().unwrap(),
        limit: NonZeroUsize::new(10).unwrap(),
        before: None,
    };
    let allowed_ev = lake
        .store
        .document_events(&lake.ds, allow.clone(), &ev_req)
        .await
        .unwrap();
    assert_ne!(allowed_ev.events.len(), 0);
    let denied_ev = lake
        .store
        .document_events(&lake.ds, deny.clone(), &ev_req)
        .await
        .unwrap();
    assert_eq!(denied_ev.events.len(), 0);
}

#[sqlx::test]
async fn read_access_granted_arm_reaches_every_read_path(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let allow = ReadAccess::Granted(ReadGrant::allow_all());
    let deny = ReadAccess::Granted(ReadGrant::deny_all());

    let mut allow_listener = Listener::new("*");
    allow_listener.visible.access = allow.clone();
    let mut allow_sub = lake.listen(allow_listener).await;

    let mut deny_listener = Listener::new("*");
    deny_listener.visible.access = deny.clone();
    let mut deny_sub = lake.listen(deny_listener).await;

    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"post"}},{"create":{"_id":"drafts.a","_type":"post"}}]"#,
    )
    .await;
    sequenced(&lake, 1).await;

    // 1. Listen path: allow sees both documents; deny sees none.
    let got = events(&mut allow_sub, 2).await;
    assert_eq!(got[0]["documentId"], "a");
    assert_eq!(got[1]["documentId"], "drafts.a");
    quiet(&mut deny_sub, Duration::from_millis(200)).await;

    // 2. Query path: allow sees both; deny sees none.
    assert_eq!(query_ids(&lake, allow.clone()).await, ["a", "drafts.a"]);
    assert_eq!(query_ids(&lake, deny.clone()).await, Vec::<String>::new());

    // 3. Doc fetch path: allow returns both; deny omits both for Permission.
    let fetch_req = FetchRequest {
        ids: vec![
            RequestedId::Document("a".parse().unwrap()),
            RequestedId::Document("drafts.a".parse().unwrap()),
        ],
        include_all_versions: false,
    };
    let fetched_allow = lake
        .store
        .fetch_in(&lake.ds.scope, &fetch_req, |_| allow.clone())
        .await
        .unwrap();
    assert!(
        fetched_allow
            .iter()
            .all(|entry| matches!(entry, Fetched::Found { .. }))
    );
    let fetched_deny = lake
        .store
        .fetch_in(&lake.ds.scope, &fetch_req, |_| deny.clone())
        .await
        .unwrap();
    assert!(fetched_deny.iter().all(|entry| matches!(
        entry,
        Fetched::Omitted {
            reason: OmitReason::Permission,
            ..
        }
    )));

    // 4. History paths: documents_at, history_transactions, document_events.
    check_history_paths(&lake, &allow, &deny).await;
}
