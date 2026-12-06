//! Materializing a transaction's document bodies (W5 brief §2.2), the one
//! implementation listeners and webhooks share: a created or deleted
//! document follows from its effects alone (each patch from or to `null`);
//! an updated one is rolled forward with `effects.apply` from a
//! [`BodyCache`] that holds its previous revision, else read as the
//! transaction left it ([`Store::documents_after`], at most
//! [`COLD_BATCH`] documents per statement) and rolled back with
//! `effects.revert`.
//!
//! [`BodyCache`] is the port for the one real difference: the listener
//! keeps the node's recent bodies (`liberty-listen`, bounded by
//! `ListenLimits::document_cache_bytes`); the webhook worker, which reads
//! each transaction once, keeps none ([`NoCache`]).

use std::sync::Arc;

use liberty_core::Rev;
use liberty_mendoza::Patch;
use liberty_value::Value;

use super::body::{Bodies, Body};
use super::decode::{ChangeKind, ChangedDoc, ChangedTxn};
use super::error::{Corruption, LogError};
use crate::catalog::DatasetHandle;
use crate::log::apply_effect;
use crate::store::Store;

/// The most updated documents one history walk reads when the cache does
/// not hold them: a large transaction is read in batches, never in one
/// unbounded statement.
pub const COLD_BATCH: usize = 16;

/// Document bodies at the revision a transaction left them, by dataset
/// id and stored document id.
pub trait BodyCache: Send + Sync {
    /// `id`'s body in dataset `ds`, if held at revision `rev`.
    fn get(&self, ds: i32, id: &Arc<str>, rev: &Rev) -> Option<Arc<Body>>;
    /// `id`'s body in `ds` after a transaction: `after` at revision `rev`,
    /// or no body (deleted).
    fn put(&self, ds: i32, id: &Arc<str>, rev: &Rev, after: Option<&Arc<Body>>);
}

/// A [`BodyCache`] that holds nothing: every update is read from the log.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCache;

impl BodyCache for NoCache {
    fn get(&self, _ds: i32, _id: &Arc<str>, _rev: &Rev) -> Option<Arc<Body>> {
        None
    }

    fn put(&self, _ds: i32, _id: &Arc<str>, _rev: &Rev, _after: Option<&Arc<Body>>) {}
}

/// One dataset's document bodies.
#[derive(Clone)]
pub struct Materializer {
    store: Store,
    ds: DatasetHandle,
    cache: Arc<dyn BodyCache>,
}

impl Materializer {
    /// Bodies of `ds`, read through `store`, kept in `cache`.
    pub fn new(store: Store, ds: DatasetHandle, cache: Arc<dyn BodyCache>) -> Self {
        Self { store, ds, cache }
    }

    /// Fills the bodies of every document of `txn` that `required` selects
    /// and that has none yet. O(patch work) per selected document, plus one
    /// store read per [`COLD_BATCH`] updates the cache does not hold.
    pub async fn fill<X: Sync>(
        &self,
        txn: &ChangedTxn<X>,
        required: impl Fn(&ChangedDoc<X>) -> bool,
    ) -> Result<(), LogError> {
        let mut misses = Vec::new();
        for doc in &txn.docs {
            if !required(doc) || doc.bodies().is_some() {
                continue;
            }
            let bodies = match &doc.kind {
                ChangeKind::Created => Bodies {
                    before: None,
                    after: patched(txn, doc, &Value::Null, &doc.apply, &txn.result_rev)?,
                },
                ChangeKind::Deleted(previous) => Bodies {
                    before: patched(txn, doc, &Value::Null, &doc.revert, previous)?,
                    after: None,
                },
                ChangeKind::Updated(previous) => {
                    let Some(before) = self.cache.get(self.ds.id, &doc.id_text, previous) else {
                        misses.push((doc, previous));
                        if misses.len() == COLD_BATCH {
                            self.read_through(txn, &misses).await?;
                            misses.clear();
                        }
                        continue;
                    };
                    Bodies {
                        after: patched(txn, doc, &before.value, &doc.apply, &txn.result_rev)?,
                        before: Some(before),
                    }
                }
            };
            self.install(txn, doc, bodies)?;
        }
        if !misses.is_empty() {
            self.read_through(txn, &misses).await?;
        }
        Ok(())
    }

    /// The exact bodies after `txn` of `misses`, each rolled back with its
    /// revert to its previous revision.
    async fn read_through<X>(
        &self,
        txn: &ChangedTxn<X>,
        misses: &[(&ChangedDoc<X>, &Rev)],
    ) -> Result<(), LogError> {
        let ids = misses.iter().map(|(doc, _)| &doc.id).collect::<Vec<_>>();
        let values = self
            .store
            .documents_after(&self.ds, &ids, txn.seq, &txn.txn)
            .await
            .map_err(|error| LogError::from_read(txn.seq, error))?;
        if values.len() != misses.len() {
            return Err(corrupt(txn, "incomplete document walk"));
        }
        for (&(doc, previous), value) in misses.iter().zip(values) {
            let after = value.ok_or_else(|| {
                corrupt(txn, format!("updated {} has no body after", doc.id_text))
            })?;
            let bodies = Bodies {
                before: patched(txn, doc, &after, &doc.revert, previous)?,
                after: Some(body(txn, doc, after)?),
            };
            self.install(txn, doc, bodies)?;
        }
        Ok(())
    }

    /// Sets `doc`'s bodies, then (only once the transaction accepted them,
    /// so a second install can neither overwrite nor evict the first)
    /// publishes its body after to the cache.
    fn install<X>(
        &self,
        txn: &ChangedTxn<X>,
        doc: &ChangedDoc<X>,
        bodies: Bodies,
    ) -> Result<(), LogError> {
        let after = bodies.after.clone();
        if doc.set_bodies(bodies).is_err() {
            return Err(corrupt(txn, "document bodies were installed twice"));
        }
        self.cache
            .put(self.ds.id, &doc.id_text, &txn.result_rev, after.as_ref());
        Ok(())
    }
}

/// `patch` applied to `base`, leading to revision `rev` (`apply_effect`):
/// the body, or `None` for `null`.
fn patched<X>(
    txn: &ChangedTxn<X>,
    doc: &ChangedDoc<X>,
    base: &Value,
    patch: &Patch,
    rev: &Rev,
) -> Result<Option<Arc<Body>>, LogError> {
    match apply_effect(base, patch, rev) {
        Ok(Value::Null) => Ok(None),
        Ok(value) => body(txn, doc, value).map(Some),
        Err(error) => Err(corrupt(
            txn,
            format!("the effects of {}: {error}", doc.id_text),
        )),
    }
}

/// `value` as `doc`'s body.
fn body<X>(txn: &ChangedTxn<X>, doc: &ChangedDoc<X>, value: Value) -> Result<Arc<Body>, LogError> {
    Body::new(value).map_err(|error| corrupt(txn, format!("the body of {}: {error}", doc.id_text)))
}

fn corrupt<X>(txn: &ChangedTxn<X>, reason: impl std::fmt::Display) -> LogError {
    LogError::Corrupt(Corruption::undecodable(txn.seq, reason))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use liberty_core::{AclMode, DatasetScope, Rev};
    use liberty_mendoza::create_patch;
    use liberty_value::Value;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::{Body, BodyCache, Materializer};
    use crate::catalog::DatasetHandle;
    use crate::config::StoreOptions;
    use crate::log::change::{Bodies, ChangedTxn, Corruption, LogError};
    use crate::log::{LogDocument, LogEntry, Seq};
    use crate::store::Store;

    /// Records every body published to it.
    #[derive(Default)]
    struct Recorded(Mutex<Vec<(Rev, Option<Arc<Body>>)>>);

    impl BodyCache for Recorded {
        fn get(&self, _ds: i32, _id: &Arc<str>, _rev: &Rev) -> Option<Arc<Body>> {
            None
        }

        fn put(&self, _ds: i32, _id: &Arc<str>, rev: &Rev, after: Option<&Arc<Body>>) {
            let mut seen = self.0.lock().unwrap();
            seen.push((rev.clone(), after.cloned()));
        }
    }

    /// A store that never connects: a create reads nothing.
    fn offline() -> Store {
        let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        Store::from_pool(pool, StoreOptions::TEST).unwrap()
    }

    fn create(id: &str) -> ChangedTxn {
        let after = Value::try_from(&serde_json::json!({"_id": id, "_type": "t"})).unwrap();
        let effects = serde_json::json!({
            "apply": create_patch(&Value::Null, &after).unwrap().to_json(),
            "revert": create_patch(&after, &Value::Null).unwrap().to_json(),
        });
        ChangedTxn::decode(LogEntry {
            seq: Seq::from(1),
            txn: "t1".parse().unwrap(),
            committed_at: liberty_core::Timestamp::from_micros(0).unwrap(),
            author: None,
            documents: vec![LogDocument {
                id: id.parse().unwrap(),
                previous_rev: None,
                mutations: "[]".into(),
                effects: effects.to_string().into(),
            }],
        })
        .unwrap()
    }

    /// A second install is refused, and neither overwrites the document's
    /// bodies nor reaches the cache: what the cache holds is what the
    /// transaction accepted.
    #[tokio::test]
    async fn a_second_install_is_refused_and_never_published() {
        let ds = DatasetHandle {
            id: 1,
            scope: DatasetScope {
                project: "p1".parse().unwrap(),
                dataset: "d1".parse().unwrap(),
            },
            acl_mode: AclMode::Private,
        };
        let cache = Arc::new(Recorded::default());
        let bodies = Materializer::new(offline(), ds, cache.clone());
        let txn = create("a");
        bodies.fill(&txn, |_| true).await.unwrap();
        let first = Arc::clone(txn.docs[0].bodies().unwrap().after.as_ref().unwrap());
        let removed = Bodies {
            before: Some(Arc::clone(&first)),
            after: None,
        };
        let error = bodies.install(&txn, &txn.docs[0], removed).unwrap_err();
        assert!(matches!(
            error,
            LogError::Corrupt(Corruption::Undecodable { seq: 1, .. })
        ));
        let after = txn.docs[0].bodies().unwrap().after.as_ref().unwrap();
        assert!(Arc::ptr_eq(after, &first));
        {
            let seen = cache.0.lock().unwrap();
            assert_eq!(seen.len(), 1, "only the accepted bodies are published");
            assert!(Arc::ptr_eq(seen[0].1.as_ref().unwrap(), &first));
        }
        // Filling again leaves filled documents alone.
        bodies.fill(&txn, |_| true).await.unwrap();
        assert_eq!(cache.0.lock().unwrap().len(), 1);
    }
}
