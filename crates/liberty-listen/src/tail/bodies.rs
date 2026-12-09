//! The node's document cache ([`NodeBodies`]): the listener's adapter of
//! the store's [`BodyCache`] port, so that the one materializer
//! (`liberty_store::Materializer`, shared with the webhook worker) rolls
//! an updated document forward from the revision a tailer last saw instead
//! of reading it again. One cache serves the node's tailers and resumes,
//! bounded by `ListenLimits::document_cache_bytes` in all.

use std::sync::Arc;

use liberty_core::{ListenLimits, Rev};
use liberty_store::{Body, BodyCache};
use quick_cache::Weighter;
use quick_cache::sync::Cache;

/// A cached body's key: the dataset id and the document id.
type BodyKey = (i32, Arc<str>);

/// Weighs a cached body by its bytes.
#[derive(Debug, Clone, Copy)]
struct BodyWeight;

impl Weighter<BodyKey, (Rev, Arc<Body>)> for BodyWeight {
    fn weight(&self, _key: &BodyKey, (_, body): &(Rev, Arc<Body>)) -> u64 {
        body.weight()
    }
}

/// A typical cached body, a sizing hint for the cache's tables.
const TYPICAL_BODY_BYTES: u32 = 8 << 10;

/// The node's document bodies, each at the revision a transaction left
/// it, for every dataset with listeners: one bound for the node.
pub(crate) struct NodeBodies(Cache<BodyKey, (Rev, Arc<Body>), BodyWeight>);

impl NodeBodies {
    pub(crate) fn new(limits: &ListenLimits) -> Self {
        let capacity = limits.document_cache_bytes;
        let items = (capacity / TYPICAL_BODY_BYTES).max(16) as usize;
        Self(Cache::with_weighter(items, u64::from(capacity), BodyWeight))
    }
}

impl BodyCache for NodeBodies {
    /// Skipped revisions need no update: a hit requires the exact
    /// previous revision.
    fn get(&self, ds: i32, id: &Arc<str>, rev: &Rev) -> Option<Arc<Body>> {
        let (cached, body) = self.0.get(&(ds, Arc::clone(id)))?;
        (&cached == rev).then_some(body)
    }

    fn put(&self, ds: i32, id: &Arc<str>, rev: &Rev, after: Option<&Arc<Body>>) {
        let key = (ds, Arc::clone(id));
        match after {
            Some(after) => self.0.insert(key, (rev.clone(), Arc::clone(after))),
            None => {
                self.0.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::ListenLimits;
    use liberty_store::{Body, BodyCache};

    use super::NodeBodies;

    #[test]
    fn a_body_is_found_only_at_its_revision_and_a_delete_forgets_it() {
        let cache = NodeBodies::new(&ListenLimits::DEFAULT);
        let id = "a".into();
        let body = Body::new(r#"{"_id":"a"}"#.parse().unwrap()).unwrap();
        let (r1, r2) = ("r1".parse().unwrap(), "r2".parse().unwrap());
        cache.put(1, &id, &r1, Some(&body));
        assert!(cache.get(1, &id, &r1).is_some());
        assert!(cache.get(1, &id, &r2).is_none(), "another revision");
        assert!(cache.get(2, &id, &r1).is_none(), "another dataset");
        cache.put(1, &id, &r2, None);
        assert!(cache.get(1, &id, &r1).is_none());
    }
}
