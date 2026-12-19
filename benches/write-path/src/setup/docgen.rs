//! Deterministic, Sanity-shaped seed documents: document `n` is a pure
//! function of `n`, so the parity checker regenerates the base state
//! instead of storing a second copy of it.

use anyhow::Result;
use liberty_value::Value;
use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;

/// The transaction id every seeded document carries as `_rev`; the seed is
/// recorded as one sequenced transaction with this id (seq 1).
pub(crate) const SEED_TXN: &str = "seed";

/// `_createdAt`/`_updatedAt` of seeded documents (canonical form).
pub(crate) const SEED_AT: &str = "2026-01-01T00:00:00Z";

/// Studio-like document types; `article` is the one the read workloads
/// filter on.
pub(crate) const TYPES: [&str; 10] = [
    "article", "author", "category", "page", "product", "post", "event", "person", "place",
    "review",
];

/// Categories an article references (`category._ref`).
pub(crate) const CATEGORIES: u64 = 20;

/// The id of seed document `n`.
pub(crate) fn doc_id(n: u64) -> String {
    format!("doc-{n:08}")
}

/// The type of seed document `n`.
pub(crate) fn doc_type(n: u64) -> &'static str {
    TYPES[(n % 10) as usize]
}

/// The category id `c` (the referenced document id).
pub(crate) fn category_id(c: u64) -> String {
    format!("category-{c:02}")
}

const WORDS: [&str; 16] = [
    "lake", "content", "studio", "schema", "query", "listen", "patch", "draft", "release",
    "portable", "text", "asset", "image", "dataset", "project", "revision",
];

fn words(rng: &mut SmallRng, count: usize) -> String {
    let mut out = String::with_capacity(count * 8);
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(WORDS[rng.random_range(0..WORDS.len())]);
    }
    out
}

/// Seed document `n` as a value (about 1.5 KB of JSON): a title, slug,
/// category and author references, a date, a rating, tags and a four-block
/// Portable Text body with keyed blocks and spans.
pub(crate) fn seed_doc(n: u64) -> Result<Value> {
    let mut rng = SmallRng::seed_from_u64(n);
    let title = words(&mut rng, 4);
    let blocks: Vec<serde_json::Value> = (0..4)
        .map(|b| {
            json!({
                "_type": "block",
                "_key": format!("b{n:x}{b}"),
                "style": if b == 0 { "h2" } else { "normal" },
                "markDefs": [],
                "children": [
                    {"_type": "span", "_key": format!("s{n:x}{b}"), "marks": [], "text": words(&mut rng, 22)}
                ]
            })
        })
        .collect();
    let doc = json!({
        "_id": doc_id(n),
        "_type": doc_type(n),
        "_rev": SEED_TXN,
        "_createdAt": SEED_AT,
        "_updatedAt": SEED_AT,
        "title": title,
        "slug": {"_type": "slug", "current": format!("{}-{n}", title.replace(' ', "-"))},
        "category": {"_type": "reference", "_ref": category_id(n % CATEGORIES)},
        "author": {"_type": "reference", "_ref": format!("person-{:04}", rng.random_range(0..500u32))},
        "publishedAt": format!("2025-{:02}-{:02}T{:02}:00:00Z", 1 + n % 12, 1 + n % 28, n % 24),
        "rating": rng.random_range(0..6u32),
        "tags": (0..3).map(|_| words(&mut rng, 1)).collect::<Vec<_>>(),
        "body": blocks,
    });
    Ok(Value::from_slice(&serde_json::to_vec(&doc)?)?)
}

/// Seed index of `id`, if it is a seed document id.
pub(crate) fn seed_index(id: &str) -> Option<u64> {
    id.strip_prefix("doc-")?.parse().ok()
}
