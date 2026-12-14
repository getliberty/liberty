//! The hooks a worker has opened ([`Profiles`]): each stored hook opened
//! (sealed secret and headers), checked and compiled once per version of
//! its row, then reused for every change and attempt until the row
//! changes. Bounded: past `WebhookLimits::cached_hooks` entries the cache
//! starts over. Rules compile through the process's compiled queries
//! (`QueryCache`, kept for the hook's project), so a hook reopened (a new
//! version, the other worker, a cache that started over) or another hook
//! with the same filter or projection compiles nothing again, under the
//! process's query limits (those listeners' filters compile under too).
//!
//! A hook that does not open (a sealed value that does not open, stored
//! settings the webhook model refuses, a rule that no longer compiles)
//! follows one policy, [`unopened`], in both workers: it is logged by id
//! with why, and its messages fail without an attempt; the other hooks go
//! on.
//!
//! **Security (human review):** holds opened secrets in memory.

use std::collections::HashMap;
use std::sync::Arc;

use liberty_core::{QueryLimits, WebhookId};
use liberty_groq::QueryCache;
use liberty_manage::secrets::KeyProvider;
use liberty_manage::webhook::{HookProfile, ProfileError};
use liberty_store::DeliveryHook;

use super::wiring::WebhookWiring;

pub(super) struct Profiles {
    keys: Option<Arc<dyn KeyProvider>>,
    queries: Arc<QueryCache>,
    limits: QueryLimits,
    cache: HashMap<WebhookId, Arc<HookProfile>>,
    capacity: usize,
}

impl Profiles {
    /// No hook opened yet: hooks open with `wiring`'s keys and compile
    /// through its queries; at most `capacity` are kept.
    pub(super) fn new(wiring: &WebhookWiring, capacity: usize) -> Self {
        Self {
            keys: wiring.keys.clone(),
            queries: Arc::clone(&wiring.queries),
            limits: wiring.query_limits,
            cache: HashMap::new(),
            capacity,
        }
    }

    /// The limits hooks' rules compile and run under.
    pub(super) const fn query_limits(&self) -> QueryLimits {
        self.limits
    }

    /// `hook` opened: from the cache when its row is unchanged. O(1), or
    /// one [`HookProfile::open`].
    pub(super) fn open(&mut self, hook: &DeliveryHook) -> Result<Arc<HookProfile>, ProfileError> {
        if let Some(profile) = self.cache.get(&hook.row.id)
            && profile.version == hook.row.updated_at
        {
            return Ok(Arc::clone(profile));
        }
        let profile = Arc::new(HookProfile::open(
            hook,
            self.keys.as_deref(),
            (&self.queries, self.limits),
        )?);
        if self.cache.len() >= self.capacity {
            self.cache.clear();
        }
        self.cache.insert(hook.row.id.clone(), Arc::clone(&profile));
        Ok(profile)
    }
}

/// The one policy for hook `id` that does not open (module header): logged
/// here; the caller fails its message without an attempt.
pub(super) fn unopened(id: &WebhookId, error: &ProfileError) {
    tracing::error!(
        webhook = %id,
        %error,
        "a webhook could not be opened; its messages fail without an attempt"
    );
}
