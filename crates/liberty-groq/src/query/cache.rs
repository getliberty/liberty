//! [`QueryCache`]: compiled queries kept for reuse, so a query text a
//! server sees again is compiled once and run many times.
//!
//! What a compiled query depends on is exactly what [`parse_in`] reads:
//! the text, the [`ParseOptions`] (mode, GROQ dialect, inline limits,
//! sharing, indexing) and, through constant folding, the context's
//! [`QueryLimits`] (a fold over a limit is left to evaluation, so other
//! limits give another tree and another carried charge) and its deadline.
//! The key is the first three and the [`ProjectId`] the query runs in.
//! Nothing else of the context is read while compiling: parameters are
//! bound at evaluation (`lower::bind`), and identity, perspective and
//! clock are evaluation inputs, so one entry serves every caller of its
//! project with any parameters.
//!
//! The project is in the key although compiling does not read it: it
//! partitions the cache by tenant. A hit is faster than a compile, so a
//! cache shared across projects would tell one tenant whether another ran
//! a given text, and texts can embed ids and values. One cache and one
//! byte budget serve every project; no entry is shared between two.
//!
//! A fold the deadline
//! stopped leaves its node to evaluation (correct, but not what a compile
//! with time left gives), so a query compiled while its deadline expired
//! is used for its request and not kept. Errors are never kept.
//!
//! Bounds ([`QueryCacheLimits`]): entries are weighed by
//! [`Query::weight`](super::parsed::Query) plus their key, and the cache
//! holds at most `bytes` of them; a text or compiled query heavier than
//! `max_entry_bytes` is compiled for its request only. `quick_cache`'s
//! S3-FIFO admits a new key into a small probationary queue, so a flood of
//! one-off texts (hostile or not) is evicted from there without touching
//! the queries that repeat; its hasher is seeded per process.
//!
//! Concurrent misses of one key each compile (no single flight): compile
//! runs under each request's own deadline, and waiting on another
//! request's compile would tie one deadline to another. Such a duplicate
//! is microseconds of work and the second insert replaces an equal entry.
//!
//! Lookup and insert are `O(text)` (hashing and comparing the key) plus
//! amortised `O(1)` eviction.
//!
//! A kept query handed out counts a hit, a compile a miss and every
//! eviction an eviction, into the cache's [`CacheStats`] (one relaxed
//! atomic add each), which the server exports as `liberty.cache.*` with
//! `liberty.cache.name` = `groq_compile` ([`QueryCache::stats`]). A
//! [`QueryCache::get`] that finds nothing counts nothing: its caller
//! compiles next, which counts the miss once.

use std::sync::Arc;

use liberty_core::telemetry::{CacheStats, CacheTally, CountEvictions};
use liberty_core::{ProjectId, QueryCacheLimits, QueryLimits};
use quick_cache::sync::Cache;
use quick_cache::{DefaultHashBuilder, Equivalent, Weighter};

use super::options::ParseOptions;
use super::parsed::{Query, parse_in};
use crate::Error;
use crate::eval::{Deadline, EvalContext};

/// A sizing hint for the cache's tables (not a budget): a typical entry's
/// weight, a Studio list or search query. A wrong guess within an order of magnitude
/// only changes bookkeeping overhead.
const TYPICAL_ENTRY_BYTES: u64 = 32 << 10;

/// What a compiled query depends on, in the project it is kept for.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Key {
    project: ProjectId,
    text: Box<str>,
    options: ParseOptions,
    limits: QueryLimits,
}

/// [`Key`] borrowed: a lookup copies nothing. Its fields hash as
/// [`Key`]'s do, in the same order.
#[derive(Hash)]
struct KeyRef<'a> {
    project: &'a ProjectId,
    text: &'a str,
    options: &'a ParseOptions,
    limits: &'a QueryLimits,
}

impl Equivalent<Key> for KeyRef<'_> {
    fn equivalent(&self, key: &Key) -> bool {
        *self.project == key.project
            && self.text == &*key.text
            && *self.options == key.options
            && *self.limits == key.limits
    }
}

impl KeyRef<'_> {
    fn key(&self) -> Key {
        Key {
            project: self.project.clone(),
            text: self.text.into(),
            options: *self.options,
            limits: *self.limits,
        }
    }
}

/// Weighs an entry by its estimated heap bytes: its key (with its text)
/// and the compiled query ([`Query::weight`]).
#[derive(Debug, Clone, Copy)]
struct EntryWeighter;

impl Weighter<Key, Arc<Query>> for EntryWeighter {
    fn weight(&self, key: &Key, query: &Arc<Query>) -> u64 {
        entry_weight(key.project.as_ref().len(), key.text.len(), query)
    }
}

fn entry_weight(project_len: usize, text_len: usize, query: &Query) -> u64 {
    (size_of::<Key>() + project_len + text_len) as u64 + query.weight(text_len)
}

/// Compiled queries kept for reuse across requests and threads, at most
/// [`QueryCacheLimits::bytes`] of them (see the module header for the key
/// and the bounds). One per process; cheap to share behind an `Arc`.
pub struct QueryCache {
    entries: Cache<Key, Arc<Query>, EntryWeighter, DefaultHashBuilder, CountEvictions>,
    stats: Arc<CacheStats>,
    max_entry_bytes: u64,
}

impl std::fmt::Debug for QueryCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryCache")
            .field("entries", &self.entries.len())
            .field("weight", &self.entries.weight())
            .field("capacity", &self.entries.capacity())
            .field("max_entry_bytes", &self.max_entry_bytes)
            .field("stats", &self.stats.tally())
            .finish()
    }
}

/// How many typical entries fit in `bytes`: the table sizing hint, at
/// least 1 and at most `u32::MAX` (any larger table is waste).
const fn items_hint(bytes: u64) -> usize {
    let items = bytes / TYPICAL_ENTRY_BYTES;
    if items == 0 {
        1
    } else if items > u32::MAX as u64 {
        u32::MAX as usize
    } else {
        items as usize
    }
}

impl QueryCache {
    /// An empty cache within `limits`.
    pub fn new(limits: QueryCacheLimits) -> Self {
        let stats = Arc::new(CacheStats::new());
        Self {
            entries: Cache::with(
                items_hint(limits.bytes),
                limits.bytes,
                EntryWeighter,
                DefaultHashBuilder::default(),
                CountEvictions(Arc::clone(&stats)),
            ),
            stats,
            max_entry_bytes: limits.max_entry_bytes.min(limits.bytes),
        }
    }

    /// The query `text` compiled with `options` under `limits`, when kept
    /// for `project`; never compiles. Counts a hit when it finds one. Cheap
    /// enough for an async worker: `O(text)`.
    pub fn get(
        &self,
        project: &ProjectId,
        text: &str,
        options: &ParseOptions,
        limits: &QueryLimits,
    ) -> Option<Arc<Query>> {
        let found = self.admits_text(text).then(|| {
            self.entries.get(&KeyRef {
                project,
                text,
                options,
                limits,
            })
        });
        let query = found.flatten();
        if query.is_some() {
            self.stats.hit();
        }
        query
    }

    /// [`parse_in`] with reuse: the query kept for `project` with `text`,
    /// `options` and `cx.limits`, else `text` compiled under `cx` (its
    /// limits and deadline) and kept for `project` when it may be (module
    /// header). The result is the one [`parse_in`] gives; its error is
    /// never kept.
    pub fn compile(
        &self,
        project: &ProjectId,
        text: &str,
        options: &ParseOptions,
        cx: &EvalContext,
    ) -> Result<Arc<Query>, Error> {
        if let Some(query) = self.get(project, text, options, &cx.limits) {
            return Ok(query);
        }
        self.stats.miss();
        let query = Arc::new(parse_in(text, options, cx)?);
        let stopped = cx.deadline.as_deref().is_some_and(Deadline::expired);
        if !stopped
            && self.admits_text(text)
            && entry_weight(project.as_ref().len(), text.len(), &query) <= self.max_entry_bytes
        {
            let key = KeyRef {
                project,
                text,
                options,
                limits: &cx.limits,
            };
            self.entries.insert(key.key(), Arc::clone(&query));
        }
        Ok(query)
    }

    /// Its lookups and evictions so far (`liberty.cache.*`).
    pub fn stats(&self) -> CacheTally {
        self.stats.tally()
    }

    /// Queries kept now.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no query is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.len() == 0
    }

    /// The estimated bytes of the queries kept now, at most
    /// [`QueryCacheLimits::bytes`].
    pub fn weight(&self) -> u64 {
        self.entries.weight()
    }

    /// Whether a query of `text` can weigh little enough to be kept: its
    /// key alone holds the text.
    fn admits_text(&self, text: &str) -> bool {
        (text.len() as u64) < self.max_entry_bytes
    }
}
