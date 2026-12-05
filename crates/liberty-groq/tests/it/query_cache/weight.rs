//! The weight a cache gives an entry against what compiling it really
//! keeps on the heap, counted by `allocation-counter`'s allocator (this
//! binary links it): never below it, and on Studio queries at most
//! [`OVER`] times it (plus [`SLOT`]), as for the median suite query, so
//! the byte capacity bounds memory without wasting most of it. Some suite
//! queries weigh more: a constant folded from folded constants is charged
//! for every intermediate value (`[…][true][true]…`), an over-estimate
//! that errs on the side of memory.

use allocation_counter::measure;
use liberty_core::QueryCacheLimits;
use liberty_groq::{DateTime, EvalContext, ParseOptions, QueryCache, parse_in};

use crate::suite_load;

/// How far the estimate may run over the real bytes.
const OVER: u64 = 4;

/// What every entry weighs besides its heap: the key and query structs a
/// cache slot holds in place (`""` keeps no heap at all).
const SLOT: u64 = 1 << 10;

/// Studio-shaped texts (written here): a list page, a global search, a
/// reference search, a document with its references, and a long literal.
const TEXTS: [&str; 5] = [
    r#"*[_type == $type && !(_id in path("drafts.**"))] | order(_updatedAt desc) [0...50] {_id, _type, _updatedAt, title, "slug": slug.current, "author": author->name}"#,
    r#"*[_type in ["post", "author", "category"] && !(_id in path("versions.**")) && (title match $t0 || name match $t0 || slug.current match $t0 || pt::text(body) match $t0)] | score(boost(title match $t0, 10), boost(name match $t0, 10), pt::text(body) match $t0) | order(_score desc) [0...50] {_type, _id, _score, "w0": title, "w1": name}"#,
    r#"*[_type == $type && (title match $t0 || slug.current match $t0) && !(_id in $exclude)] | order(_score desc, _updatedAt desc) [0...50] {_id, _type, title, "author": author->{_id, name}, "categories": categories[]->title}"#,
    r#"*[_id in [$id, "drafts." + $id]]{..., "refs": *[references(^._id)]{_id, _type, title}}"#,
    r#"*[_type == "page" && title == "a long title written out in full to weigh the literal of a query rather than its nodes, as some generated queries do with their long lists of fields and filters"]"#,
];

/// The heap bytes compiling `text` keeps (the live bytes once its query
/// is built), and the weight a cache gives it with its key.
fn measured(text: &str, options: &ParseOptions) -> Option<(u64, u64)> {
    let cx = EvalContext::new(DateTime::EPOCH);
    let mut kept = None;
    let info = measure(|| kept = Some(parse_in(text, options, &cx)));
    kept?.ok()?;
    let cache = QueryCache::new(QueryCacheLimits {
        bytes: 1 << 30,
        max_entry_bytes: 1 << 30,
    });
    cache
        .compile(&"p1".parse().unwrap(), text, options, &cx)
        .ok()?;
    // The key holds the text and the entry an `Arc`'s two counts.
    let real = u64::try_from(info.bytes_current).unwrap() + text.len() as u64 + 16;
    Some((real, cache.weight()))
}

/// `text`'s bytes and weight ([`measured`]), checked never to undercount.
fn check(text: &str, options: &ParseOptions) -> Option<(u64, u64)> {
    let (real, weight) = measured(text, options)?;
    assert!(
        weight >= real,
        "{text:?}: weight {weight} < {real} bytes kept"
    );
    Some((real, weight))
}

fn assert_close(what: &str, real: u64, weight: u64, entries: u64) {
    let bound = OVER * real + SLOT * entries;
    assert!(
        weight <= bound,
        "{what}: weight {weight} > {bound} ({real} bytes kept)"
    );
}

#[test]
fn the_weight_bounds_studio_queries() {
    for text in TEXTS {
        let (real, weight) =
            check(text, &ParseOptions::default()).unwrap_or_else(|| panic!("{text}"));
        assert_close(text, real, weight, 1);
        println!("{real:>7} B kept, weight {weight:>7}: {}", &text[..40]);
    }
}

/// Every valid suite query, when the suite is checked out (`cargo xtask
/// verify --stage unit`).
#[test]
fn the_weight_bounds_the_suite_queries() {
    let Some(suite) = suite_load::load_suite() else {
        eprintln!("note: GROQ suite not checked out; run `cargo xtask verify --stage unit`");
        return;
    };
    let mut measured: Vec<(u64, u64)> = suite
        .tests
        .iter()
        .filter(|test| test.valid)
        .filter_map(|test| check(&test.query, &test.options()))
        .collect();
    assert!(
        measured.len() > 100,
        "{} suite queries compiled",
        measured.len()
    );
    // By weight over real bytes, without dividing: `a.1 / a.0 < b.1 / b.0`.
    measured.sort_unstable_by_key(|&(real, weight)| (u128::from(weight) << 32) / u128::from(real));
    let (real, weight) = measured[measured.len() / 2];
    assert_close("the median suite query", real, weight, 1);
    println!(
        "{} suite queries: median {real} B kept, weight {weight}",
        measured.len()
    );
}
