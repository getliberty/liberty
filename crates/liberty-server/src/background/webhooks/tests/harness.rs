//! The shared harness: [`Lake`] (a dataset, the management pipeline and
//! a scripted resolver), [`Workers`] driven by hand, and the reads the
//! cases assert on.

use std::sync::Arc;
use std::time::Duration;

use liberty_core::{AclMode, Clock, DatasetScope, WebhookId, WebhookLimits};
use liberty_groq::QueryCache;
use liberty_manage::hooks::{AllowNetwork, Create, HookWithSecret};
use liberty_manage::instance::KeyRotate;
use liberty_manage::{CallContext, Handler, LocalCli, Mode, Outcome, Service};
use liberty_store::{
    ArrayKeys, Author, CommitBody, CommitMode, CommitRequest, DEFAULT_ORGANIZATION, DatasetHandle,
    MutationBatch, NewProject, ReadAccess, Store, StoreOptions, SystemClock, WriteGrants,
};
use liberty_value::Value;
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) use super::super::super::WorkerMetrics;
use super::super::{WebhookWiring, workers};
pub(super) use super::receiver::Scripted;
pub(super) use super::workers::{Workers, limits};

/// Dataset `p1.d1`, the management pipeline over it, and the resolver
/// both the pipeline and the workers ask.
pub(super) struct Lake {
    pub(super) store: Store,
    pub(super) raw: sqlx::PgPool,
    pub(super) ds: DatasetHandle,
    service: Service,
    pub(super) resolver: Arc<Scripted>,
    pub(super) wiring: WebhookWiring,
}

impl Lake {
    pub(super) async fn new(pool: PgPoolOptions, connect: PgConnectOptions) -> Self {
        let raw = pool.clone().connect_lazy_with(connect.clone());
        let store =
            Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).expect("store");
        store.migrate().await.expect("migrate");
        let project = NewProject {
            id: "p1".parse().expect("project"),
            display_name: "Hooks".to_owned(),
            organization: DEFAULT_ORGANIZATION.to_owned(),
            features: Vec::new(),
        };
        store
            .catalog()
            .upsert_project(&project)
            .await
            .expect("project");
        let scope = DatasetScope {
            project: project.id,
            dataset: "d1".parse().expect("dataset"),
        };
        let ds = dataset(&store, scope).await;
        let keys = liberty_testkit::key_provider();
        let resolver = Arc::new(Scripted::default());
        let service = Service::for_store(&store, liberty_core::Limits::DEFAULT.management)
            .expect("service")
            .with_keys(Arc::clone(&keys))
            .with_resolver(resolver.clone());
        // Registered as `liberty key init` does.
        let rotate = KeyRotate {
            key_id: keys.primary().clone(),
        };
        let operator = CallContext::local_cli(LocalCli::claim(), "uid:0".to_owned());
        let rotated = service.run(&operator, rotate, Mode::Apply, None).await;
        assert!(matches!(rotated, Ok(Outcome::Applied(_))), "{rotated:?}");
        let wiring = WebhookWiring {
            keys: Some(keys),
            resolver: resolver.clone(),
            tls: Arc::new(crate::oidc::public_tls().expect("tls")),
            queries: Arc::new(QueryCache::new(liberty_core::Limits::DEFAULT.query_cache)),
            query_limits: liberty_core::Limits::DEFAULT.query,
        };
        Self {
            store,
            raw,
            ds,
            service,
            resolver,
            wiring,
        }
    }

    /// Another dataset of `p1`, `name`.
    pub(super) async fn dataset(&self, name: &str) -> DatasetHandle {
        let scope = DatasetScope {
            project: self.ds.scope.project.clone(),
            dataset: name.parse().expect("dataset"),
        };
        dataset(&self.store, scope).await
    }

    /// Runs `sql` on the database, around the store, `$1` bound to `hook`.
    pub(super) async fn execute(&self, sql: &'static str, hook: &WebhookId) {
        sqlx::query(sql)
            .bind(hook.as_str())
            .execute(&self.raw)
            .await
            .expect(sql);
    }

    /// Runs `command` as the local operator.
    pub(super) async fn run<C: Handler>(&self, command: C) -> C::Output {
        match self.try_run(command).await.expect("the command") {
            Outcome::Applied(output) => output,
            Outcome::WouldApply(_) => panic!("planned, not applied"),
        }
    }

    /// Runs `command` as the local operator; its error is the caller's.
    pub(super) async fn try_run<C: Handler>(
        &self,
        command: C,
    ) -> Result<Outcome<C::Output>, liberty_manage::Error> {
        let ctx = CallContext::local_cli(LocalCli::claim(), "uid:0".to_owned());
        Box::pin(self.service.run(&ctx, command, Mode::Apply, None)).await
    }

    /// Lets webhooks reach `cidr`, as an operator would.
    pub(super) async fn allow(&self, cidr: &str) {
        self.run(AllowNetwork {
            cidr: cidr.to_owned(),
        })
        .await;
    }

    /// Creates hook `fields` (merged over a create on every operation of
    /// `d1`); its id.
    pub(super) async fn hook(&self, fields: Json) -> WebhookId {
        let mut body = json!({
            "project": "p1", "name": "hook", "dataset": "d1",
            "api_version": "v2021-03-25",
            "rule": {"on": ["create", "update", "delete"]},
        });
        for (key, value) in fields.as_object().expect("an object") {
            body[key] = value.clone();
        }
        let create: Create = serde_json::from_value(body).expect("a create input");
        let made: HookWithSecret = self.run(create).await;
        made.hook.id
    }

    /// Commits `mutations` as transaction `txn`, and waits until the log
    /// holds it.
    pub(super) async fn commit(&self, txn: &str, mutations: Json) {
        self.commit_in(&self.ds, txn, mutations).await;
    }

    /// Commits `mutations` to `ds` as transaction `txn`, and waits until
    /// the log holds it.
    pub(super) async fn commit_in(&self, ds: &DatasetHandle, txn: &str, mutations: Json) {
        let Value::Array(items) = mutations.to_string().parse::<Value>().expect("JSON") else {
            panic!("mutations must be an array")
        };
        let head = self.store.log_head(ds).await.expect("head").get();
        let request = CommitRequest {
            txn: txn.parse().expect("txn"),
            author: Author::new("u1"),
            body: CommitBody::Mutations(MutationBatch::decode(items).expect("mutations")),
            mode: CommitMode::Commit,
            array_keys: ArrayKeys::AsSent,
            api_version: liberty_core::api_version!(2025, 2, 19),
            selection_memory: liberty_core::EvaluationMemory::DEFAULT,
            write_grants: WriteGrants::allow_all(),
            selection_access: ReadAccess::All,
        };
        self.store.commit(ds, request).await.expect("commit");
        for _ in 0..500 {
            if self.store.log_head(ds).await.expect("head").get() > head {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("transaction {txn} was never sequenced");
    }

    /// A worker pair, as one node runs it.
    pub(super) fn workers(&self) -> Workers {
        self.workers_recording(None)
    }

    /// A worker pair whose attempts record on `metrics`.
    pub(super) fn workers_recording(&self, metrics: Option<WorkerMetrics>) -> Workers {
        self.workers_with(limits(), metrics)
    }

    /// A worker pair under `limits`.
    pub(super) fn workers_with(
        &self,
        limits: WebhookLimits,
        metrics: Option<WorkerMetrics>,
    ) -> Workers {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let (enqueue, deliver) = workers(&self.store, &self.wiring, limits, &clock, metrics);
        Workers { enqueue, deliver }
    }
}

/// Dataset `scope`, created.
async fn dataset(store: &Store, scope: DatasetScope) -> DatasetHandle {
    store
        .catalog()
        .create_dataset(&scope, AclMode::Private, None, "u1")
        .await
        .expect("dataset");
    store.dataset(&scope).await.expect("handle")
}

/// Every message of `hook`, oldest first: (status, failure count).
pub(super) async fn messages(lake: &Lake, hook: &WebhookId) -> Vec<(String, i32)> {
    sqlx::query_as(
        "SELECT status, failure_count FROM webhook_messages WHERE webhook_id = $1
         ORDER BY queue_seq",
    )
    .bind(hook.as_str())
    .fetch_all(&lake.raw)
    .await
    .expect("messages")
}

/// The test's own loopback address.
pub(super) const LOOPBACK: &str = "127.0.0.1/32";

/// Waits briefly: lets an attempt that should not happen show itself.
pub(super) async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// Asserts `hook`'s messages are all delivered: `n` of them.
pub(super) async fn delivered(lake: &Lake, hook: &WebhookId, n: usize) {
    let all = messages(lake, hook).await;
    assert_eq!(all.len(), n, "{all:?}");
    assert!(all.iter().all(|(status, _)| status == "success"), "{all:?}");
}

/// A document create mutation.
pub(super) fn create(id: &str, kind: &str, title: &str) -> Json {
    json!([{"create": {"_id": id, "_type": kind, "title": title}}])
}
