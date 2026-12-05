//! Hits, misses and the key: one test per input compiling reads (each
//! makes a second entry), and the evaluation inputs that must not.

use std::sync::Arc;

use liberty_core::{ProjectId, QueryLimits};
use liberty_groq::{GroqVersion, Indexing, InlineLimits, Mode, ParseOptions, QueryCache, Sharing};
use serde_json::json;

use super::fixture::{DEFAULT, both, context, project, roomy, run};

const LIST: &str = r#"*[_type == $type && rank >= $min] | order(rank desc) [0...5] {_id, title, "author": author->title}"#;

#[test]
fn a_hit_is_the_kept_query_and_evaluates_as_a_fresh_compile() {
    let cache = roomy();
    let cx = context(json!({"type": "post", "min": 3}));
    let (first, fresh) = both(&cache, LIST, &cx);
    let (second, _) = both(&cache, LIST, &cx);
    assert!(Arc::ptr_eq(&first, &second), "the second compile is a hit");
    assert_eq!(cache.len(), 1);
    // Same value and the same steps: the fold charge is carried by the
    // kept query, as by a fresh one.
    assert_eq!(run(&second, &cx), run(&fresh, &cx));
}

#[test]
fn a_query_not_kept_is_a_miss() {
    let cache = roomy();
    let options = ParseOptions::default();
    let limits = context(json!({})).limits;
    assert!(cache.get(&project(), LIST, &options, &limits).is_none());
    assert!(cache.is_empty());
}

/// The cache is partitioned by project: a text one project compiled is a
/// miss for another (its first call compiles and keeps its own entry), so
/// no tenant can time whether another ran a text.
#[test]
fn two_projects_never_share_an_entry() {
    let cache = roomy();
    let cx = context(json!({"type": "post", "min": 3}));
    let options = ParseOptions::default();
    let (one, two): (ProjectId, ProjectId) = ("p1".parse().unwrap(), "p2".parse().unwrap());
    let first = cache.compile(&one, LIST, &options, &cx).unwrap();
    assert!(
        cache.get(&two, LIST, &options, &cx.limits).is_none(),
        "the second project's first call is a miss"
    );
    let second = cache.compile(&two, LIST, &options, &cx).unwrap();
    assert!(
        !Arc::ptr_eq(&first, &second),
        "each project has its own entry"
    );
    assert_eq!(cache.len(), 2);
    let again = cache.get(&one, LIST, &options, &cx.limits).unwrap();
    assert!(
        Arc::ptr_eq(&first, &again),
        "the first project still hits its own"
    );
}

/// Compiles `text` with `a` then `b` into one cache: two entries, two
/// distinct queries, each a hit on its own key afterwards.
fn distinct(
    text_a: &str,
    a: (ParseOptions, QueryLimits),
    text_b: &str,
    b: (ParseOptions, QueryLimits),
) {
    let cache = roomy();
    let compile = |text: &str, (options, limits): (ParseOptions, QueryLimits)| {
        let mut cx = context(json!({"type": "post", "min": 3}));
        cx.limits = limits;
        cache
            .compile(&project(), text, &options, &cx)
            .unwrap_or_else(|e| panic!("{text}: {e}"))
    };
    let first = compile(text_a, a);
    let second = compile(text_b, b);
    assert!(
        !Arc::ptr_eq(&first, &second),
        "a different input is a different key"
    );
    assert_eq!(cache.len(), 2);
    assert!(Arc::ptr_eq(&first, &compile(text_a, a)), "a is still a hit");
    assert!(Arc::ptr_eq(&second, &compile(text_b, b)), "b is a hit");
}

fn defaults() -> (ParseOptions, QueryLimits) {
    (ParseOptions::default(), DEFAULT.query)
}

fn with_options(change: impl FnOnce(&mut ParseOptions)) -> (ParseOptions, QueryLimits) {
    let mut options = ParseOptions::default();
    change(&mut options);
    (options, DEFAULT.query)
}

#[test]
fn the_text_is_part_of_the_key() {
    distinct(LIST, defaults(), "*[_type == $type]", defaults());
}

#[test]
fn the_mode_is_part_of_the_key() {
    distinct(
        LIST,
        defaults(),
        LIST,
        with_options(|o| o.mode = Mode::Delta),
    );
}

#[test]
fn the_groq_version_is_part_of_the_key() {
    distinct(
        LIST,
        defaults(),
        LIST,
        with_options(|o| o.version = GroqVersion::Legacy),
    );
}

#[test]
fn the_inline_limits_are_part_of_the_key() {
    let inline = InlineLimits {
        max_depth: 3,
        max_source_bytes: 1 << 10,
    };
    distinct(LIST, defaults(), LIST, with_options(|o| o.inline = inline));
}

#[test]
fn sharing_is_part_of_the_key() {
    distinct(
        LIST,
        defaults(),
        LIST,
        with_options(|o| o.sharing = Sharing::Off),
    );
}

#[test]
fn indexing_is_part_of_the_key() {
    distinct(
        LIST,
        defaults(),
        LIST,
        with_options(|o| o.indexing = Indexing::Off),
    );
}

/// Folding runs under the query limits: a fold over a limit is left to
/// evaluation, so other limits may give another tree and another charge
/// carried into every evaluation.
#[test]
fn the_query_limits_are_part_of_the_key() {
    let tight = QueryLimits {
        max_steps: 1,
        ..DEFAULT.query
    };
    distinct(LIST, defaults(), LIST, (ParseOptions::default(), tight));
}

/// Parameters, identity, perspective and the clock are bound at
/// evaluation: one entry serves them all, each evaluated with its own.
#[test]
fn evaluation_inputs_are_not_part_of_the_key() {
    let cache = roomy();
    let posts = context(json!({"type": "post", "min": 3}));
    let mut authors = context(json!({"type": "author", "min": 0}));
    authors.identity = Some(Arc::from("someone"));
    authors.perspective = Some(liberty_core::Perspective::Raw);
    let (for_posts, fresh_posts) = both(&cache, LIST, &posts);
    let (for_authors, fresh_authors) = both(&cache, LIST, &authors);
    assert!(Arc::ptr_eq(&for_posts, &for_authors));
    assert_eq!(cache.len(), 1);
    assert_eq!(run(&for_posts, &posts), run(&fresh_posts, &posts));
    assert_eq!(run(&for_authors, &authors), run(&fresh_authors, &authors));
    assert_ne!(run(&for_posts, &posts).0, run(&for_authors, &authors).0);
}

/// A cache shared by two callers still compiles each text once.
#[test]
fn one_cache_serves_many_texts() {
    let cache = QueryCache::new(liberty_core::QueryCacheLimits::DEFAULT);
    let cx = context(json!({"type": "post", "min": 3}));
    for text in [LIST, "*[_type == $type]", "count(*)", "1 + 2"] {
        let (kept, fresh) = both(&cache, text, &cx);
        assert_eq!(run(&kept, &cx), run(&fresh, &cx), "{text}");
    }
    assert_eq!(cache.len(), 4);
}
