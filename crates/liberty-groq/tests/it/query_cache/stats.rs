//! The cache's own counts (`liberty.cache.*`, name `groq_compile`): one
//! hit per kept query handed out, one miss per compile, one eviction per
//! entry its byte bound drops.

use liberty_core::QueryCacheLimits;
use liberty_core::telemetry::CacheTally;
use liberty_groq::QueryCache;
use serde_json::json;

use super::fixture::{both, context, project, roomy};

#[test]
fn every_compile_through_the_cache_is_one_hit_or_one_miss() {
    let cache = roomy();
    let cx = context(json!({}));
    for _ in 0..3 {
        both(&cache, "*[_type == 'post']", &cx);
    }
    both(&cache, "*[_type == 'author']", &cx);
    let options = liberty_groq::ParseOptions::default();
    let unknown = cache.get(&project(), "*[_type == 'page']", &options, &cx.limits);
    assert!(unknown.is_none(), "a get alone compiles nothing: no miss");
    assert_eq!(
        cache.stats(),
        CacheTally {
            hits: 2,
            misses: 2,
            evictions: 0
        }
    );
}

#[test]
fn a_text_too_long_to_keep_is_a_miss() {
    let cache = QueryCache::new(QueryCacheLimits {
        bytes: 64 << 20,
        max_entry_bytes: 16,
    });
    let cx = context(json!({}));
    for _ in 0..2 {
        both(&cache, "*[_type == 'a long post type']", &cx);
    }
    assert_eq!(cache.stats().misses, 2);
    assert_eq!(cache.stats().hits, 0);
}

#[test]
fn each_entry_the_byte_bound_drops_is_one_eviction() {
    let cache = QueryCache::new(QueryCacheLimits {
        bytes: 64 << 10,
        max_entry_bytes: 16 << 10,
    });
    let cx = context(json!({}));
    let kept = 400;
    for i in 0..kept {
        both(&cache, &format!("*[_type == 't{i}'] {{_id}}"), &cx);
    }
    let stats = cache.stats();
    assert_eq!(stats.misses, kept);
    assert!(stats.evictions > 0, "nothing was evicted");
    assert_eq!(stats.evictions, kept - cache.len() as u64);
}
