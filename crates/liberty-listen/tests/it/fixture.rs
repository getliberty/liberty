//! Shared setup: a store with one dataset on the `#[sqlx::test]` database,
//! commits from mutation JSON, a hub, and listener events as JSON.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::StreamExt;
use liberty_core::{AclMode, DatasetScope, Limits, ListenLimits, ProjectId};
use liberty_groq::{DateTime, EvalContext, Mode, ParseOptions, QueryCache};
use liberty_listen::{
    End, EventShape, Hub, ListenFilter, ListenerSpec, Opening, ResumeToken, Subscription, Visible,
};
use liberty_store::{
    ArrayKeys, Author, CommitBody, CommitError, CommitMode, CommitOutcome, CommitRequest,
    DatasetHandle, MutationBatch, NewProject, ReadAccess, Store, StoreOptions,
};
use liberty_value::Value;
use liberty_wire::ListenVisibility;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The compiled queries of this test process, as the server's.
static QUERIES: LazyLock<QueryCache> =
    LazyLock::new(|| QueryCache::new(Limits::DEFAULT.query_cache));

/// The store options of these tests: the shared test options.
pub(crate) const OPTIONS: StoreOptions = StoreOptions::TEST;

/// A store with dataset `p1.d1`, a raw pool, and a hub over the store.
pub(crate) struct Lake {
    pub(crate) store: Store,
    pub(crate) ds: DatasetHandle,
    pub(crate) db: PgPool,
    pub(crate) hub: Hub,
}

impl Lake {
    pub(crate) async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        Self::with_limits(pool, connect, ListenLimits::DEFAULT).await
    }

    pub(crate) async fn with_limits(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        limits: ListenLimits,
    ) -> Self {
        let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), OPTIONS).unwrap();
        store.migrate().await.unwrap();
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                "p1".parse().unwrap(),
                "P1".to_owned(),
            ))
            .await
            .unwrap();
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        store
            .catalog()
            .create_dataset(&scope, AclMode::Public, None, "u1")
            .await
            .unwrap();
        let ds = store.dataset(&scope).await.unwrap();
        let db = PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone());
        let hub = Hub::new(store.clone(), limits);
        Self { store, ds, db, hub }
    }

    /// Commits `mutations` (a JSON array) as transaction `txn`.
    pub(crate) async fn commit(&self, txn: &str, mutations: &str) {
        commit(&self.store, &self.ds, txn, mutations).await;
    }

    /// Subscribes a listener (see [`Listener`]).
    pub(crate) async fn listen(&self, listener: Listener) -> Subscription {
        self.try_listen(listener).await.unwrap()
    }

    pub(crate) async fn try_listen(
        &self,
        listener: Listener,
    ) -> Result<Subscription, liberty_listen::ListenError> {
        let resume = listener
            .resume
            .as_deref()
            .map(str::parse::<ResumeToken>)
            .transpose()?;
        self.hub.subscribe(&self.ds, listener.spec()?, resume).await
    }
}

/// Commits `mutations` into `ds` through `store`.
pub(crate) async fn commit(store: &Store, ds: &DatasetHandle, txn: &str, mutations: &str) {
    try_commit(store, ds, txn, mutations).await.unwrap();
}

/// [`commit`], answering how it went.
pub(crate) async fn try_commit(
    store: &Store,
    ds: &DatasetHandle,
    txn: &str,
    mutations: &str,
) -> Result<CommitOutcome, CommitError> {
    let Value::Array(items) = mutations.parse::<Value>().unwrap() else {
        panic!("mutations must be an array: {mutations}")
    };
    let request = CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new("u1"),
        body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: liberty_core::api_version!(2025, 2, 19),
        selection_memory: liberty_core::EvaluationMemory::DEFAULT,
        write_grants: liberty_store::WriteGrants::allow_all(),
        selection_access: liberty_store::ReadAccess::All,
    };
    store.commit(ds, request).await
}

/// Waits until the log holds `n` transactions.
pub(crate) async fn sequenced(lake: &Lake, n: u64) {
    for _ in 0..500 {
        if lake.store.log_head(&lake.ds).await.unwrap().get() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the log never reached {n}");
}

/// A listener's request.
pub(crate) struct Listener {
    pub(crate) query: &'static str,
    pub(crate) params: serde_json::Value,
    pub(crate) shape: EventShape,
    pub(crate) visible: Visible,
    pub(crate) resume: Option<String>,
}

impl Listener {
    /// `query` with no parameters, every optional part off, all access.
    pub(crate) fn new(query: &'static str) -> Self {
        Self {
            query,
            params: json!({}),
            shape: EventShape {
                result: false,
                previous: false,
                mutations: false,
                effects: false,
                visibility: ListenVisibility::Transaction,
            },
            visible: Visible::new(ReadAccess::All, true),
            resume: None,
        }
    }

    /// Studio's pair listener for `id` and its draft (mendoza effects, no
    /// mutations: `getPairListener.ts`).
    pub(crate) fn pair(id: &str) -> Self {
        let mut listener = Self::new("*[_id in $ids]");
        listener.params = json!({"ids": [id, format!("drafts.{id}")]});
        listener.shape.effects = true;
        listener
    }

    /// The listener's spec (its filter compiles).
    pub(crate) fn to_spec(&self) -> ListenerSpec {
        self.spec().unwrap()
    }

    fn spec(&self) -> Result<ListenerSpec, liberty_listen::ListenError> {
        let serde_json::Value::Object(params) = self.params.clone() else {
            panic!("params must be an object")
        };
        let api = liberty_core::api_version!(2025, 2, 19);
        // As the API compiles a listener's filter (`routes/data/listen`).
        let options = ParseOptions::for_api(Mode::Delta, api);
        let project: ProjectId = "p1".parse().unwrap();
        let cx = EvalContext::new(DateTime::EPOCH);
        let query = QUERIES.compile(&project, self.query, &options, &cx)?;
        let limits = Limits::DEFAULT.query;
        Ok(ListenerSpec {
            filter: Arc::new(ListenFilter::new(
                query,
                self.query,
                (params, liberty_groq::Caller::default()),
                api,
                limits,
            )?),
            visible: self.visible.clone(),
            shape: self.shape,
        })
    }
}

/// The next `n` events of `sub` as JSON `data` (with `"id"`, the SSE id,
/// added), within 10 s.
pub(crate) async fn events(sub: &mut Subscription, n: usize) -> Vec<serde_json::Value> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let next = tokio::time::timeout(Duration::from_secs(10), sub.next())
            .await
            .unwrap_or_else(|_| panic!("only {} of {n} events within 10 s: {out:?}", out.len()));
        let frame = next.expect("the stream ended").expect("the stream failed");
        let data: Vec<u8> = frame
            .data()
            .iter()
            .flat_map(|chunk| chunk.to_vec())
            .collect();
        assert!(!data.contains(&b'\n'), "data is not one line");
        let mut event: serde_json::Value = serde_json::from_slice(&data).unwrap();
        event["id"] = json!(String::from_utf8(frame.id().to_vec()).unwrap());
        out.push(event);
    }
    out
}

/// Asserts that `sub` yields nothing for `wait`.
pub(crate) async fn quiet(sub: &mut Subscription, wait: Duration) {
    if let Ok(next) = tokio::time::timeout(wait, sub.next()).await {
        panic!(
            "expected no event, got {:?}",
            next.map(|item| item.map(|f| f.id().clone()))
        );
    }
}

/// How `sub` ends, within 10 s: `None` for a plain end.
pub(crate) async fn ending(sub: &mut Subscription) -> Option<End> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), sub.next())
            .await
            .expect("the stream did not end within 10 s")
        {
            Some(Ok(_)) => {}
            Some(Err(end)) => return Some(end),
            None => return None,
        }
    }
}

pub(crate) fn opened(sub: &Subscription) -> Opening {
    sub.opening()
}
