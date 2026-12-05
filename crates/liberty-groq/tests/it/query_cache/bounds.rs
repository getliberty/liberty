//! The bounds: eviction by bytes, the entry cap, what is never kept, and
//! many threads sharing one cache.

use std::sync::Arc;

use liberty_core::QueryCacheLimits;
use liberty_groq::{Deadline, Error, ParseOptions, QueryCache};
use serde_json::json;

use super::fixture::{both, context, project, roomy, run};

/// Distinct Studio-shaped texts: a list query per type name.
fn texts(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            format!(
                r#"*[_type == "t{i}" && rank >= $min] | order(rank desc) [0...5] {{_id, title}}"#
            )
        })
        .collect()
}

#[test]
fn the_weight_never_passes_the_byte_capacity() {
    let limits = QueryCacheLimits {
        bytes: 256 << 10,
        max_entry_bytes: 64 << 10,
    };
    let cache = QueryCache::new(limits);
    let cx = context(json!({"min": 1}));
    let texts = texts(2_000);
    for text in &texts {
        let (kept, fresh) = both(&cache, text, &cx);
        assert_eq!(run(&kept, &cx), run(&fresh, &cx));
        assert!(
            cache.weight() <= limits.bytes,
            "{} > {}",
            cache.weight(),
            limits.bytes
        );
    }
    assert!(
        cache.len() < texts.len(),
        "{} entries kept: nothing was evicted",
        cache.len()
    );
    assert!(!cache.is_empty());
}

#[test]
fn a_query_over_the_entry_cap_is_compiled_but_not_kept() {
    let cache = QueryCache::new(QueryCacheLimits {
        bytes: 64 << 20,
        max_entry_bytes: 512,
    });
    let cx = context(json!({"min": 1}));
    let text = &texts(1)[0];
    let (kept, fresh) = both(&cache, text, &cx);
    assert_eq!(run(&kept, &cx), run(&fresh, &cx));
    assert!(cache.is_empty());
    // A text longer than the cap is not even looked up.
    let long = format!("{text} // {}", "x".repeat(1 << 10));
    let options = ParseOptions::default();
    assert!(cache.get(&project(), &long, &options, &cx.limits).is_none());
}

#[test]
fn a_zero_capacity_keeps_nothing() {
    let cache = QueryCache::new(QueryCacheLimits {
        bytes: 0,
        max_entry_bytes: 1 << 20,
    });
    let cx = context(json!({"min": 1}));
    both(&cache, &texts(1)[0], &cx);
    assert!(cache.is_empty());
}

#[test]
fn errors_are_never_kept() {
    let cache = roomy();
    let cx = context(json!({}));
    for text in ["*[a == ]", "unknown::fn()", "*[_type == 'a'] | order("] {
        let options = ParseOptions::default();
        assert!(
            matches!(
                cache.compile(&project(), text, &options, &cx),
                Err(Error::Parse { .. } | Error::Validation { .. })
            ),
            "{text}"
        );
        assert!(
            matches!(
                cache.compile(&project(), text, &options, &cx),
                Err(Error::Parse { .. } | Error::Validation { .. })
            ),
            "{text}"
        );
    }
    assert!(cache.is_empty());
}

/// A deadline that has already passed.
struct Expired;

impl Deadline for Expired {
    fn expired(&self) -> bool {
        true
    }
}

/// A fold the deadline stops is left to evaluation: such a compile is
/// used for its request, never kept for a later one with time left.
#[test]
fn a_compile_whose_deadline_expired_is_not_kept() {
    let cache = roomy();
    let mut cx = context(json!({"min": 1}));
    cx.deadline = Some(Arc::new(Expired));
    let query = cache.compile(&project(), &texts(1)[0], &ParseOptions::default(), &cx);
    assert!(query.is_ok(), "{query:?}");
    assert!(cache.is_empty());
}

/// Threads compiling and evaluating overlapping texts with their own
/// parameters through one cache all get a fresh compile's results, and
/// the cache stays within its bytes.
#[test]
fn threads_share_one_cache() {
    let limits = QueryCacheLimits {
        bytes: 128 << 10,
        max_entry_bytes: 64 << 10,
    };
    let cache = QueryCache::new(limits);
    let texts = texts(24);
    std::thread::scope(|scope| {
        for thread in 0..8_u64 {
            let (cache, texts) = (&cache, &texts);
            scope.spawn(move || {
                for round in 0..150_u64 {
                    let text = &texts[usize::try_from((thread * 7 + round) % 24).unwrap()];
                    let cx = context(json!({"min": (thread + round) % 12}));
                    let (kept, fresh) = both(cache, text, &cx);
                    assert_eq!(run(&kept, &cx), run(&fresh, &cx), "{text}");
                    assert!(cache.weight() <= limits.bytes);
                }
            });
        }
    });
    assert!(!cache.is_empty());
}
