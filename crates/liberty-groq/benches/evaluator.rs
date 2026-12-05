//! Whole-query benchmarks of the evaluator over a 10k-document,
//! Sanity-shaped dataset, the same one (same generator, same queries) the
//! groq-js 2.0.4 reference runs (`benches/reference/groq-js/evaluator.mjs`
//! at the workspace root, which prints the digests below). Parity first:
//! each query's result must have the SHA-256 of canonical JSON (object keys
//! sorted, recursively) groq-js produced before it is timed.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_groq::{DateTime, EvalContext, MemorySource, Query, Value, evaluate, parse};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

mod perf_audit;
mod query_cache;
mod studio;

use studio::STUDIO;

/// A Studio-shaped dataset: a quarter authors, a quarter categories, half
/// posts with a slug, a date, a score `n`, an author reference, a category
/// reference and a Portable Text body.
fn dataset(n: usize) -> MemorySource {
    let documents = (0..n)
        .map(|i| {
            let score = (i * 7919) % 10007;
            let kind = i % 4;
            let doc = match kind {
                0 => json!({"_id": format!("author-{i}"), "_type": "author",
                    "name": format!("Author {i}"), "n": score}),
                1 => json!({"_id": format!("category-{i}"), "_type": "category",
                    "title": format!("Category {i}"), "n": score}),
                _ => json!({
                    "_id": format!("post-{i}"),
                    "_type": "post",
                    "title": format!("Post {i} about groq"),
                    "slug": {"_type": "slug", "current": format!("post-{i}")},
                    "publishedAt": format!("{}-0{}-1{}T12:00:00Z", 2015 + i % 12, 1 + i % 9, i % 10),
                    "n": score,
                    "author": {"_type": "reference", "_ref": format!("author-{}", i - kind)},
                    "categories": [{"_type": "reference", "_key": "c",
                        "_ref": format!("category-{}", i - kind + 1)}],
                    "body": [{"_type": "block", "_key": "b", "style": "normal",
                        "children": [{"_type": "span", "_key": "s",
                            "text": format!("Body {i}"), "marks": []}],
                        "markDefs": []}],
                }),
            };
            Value::from(doc)
        })
        .collect();
    MemorySource::new(documents)
}

/// Each workload with the SHA-256 of groq-js's canonical JSON result.
const WORKLOADS: [(&str, &str, &str); 5] = [
    (
        "filter",
        r#"*[_type == "post" && defined(slug) && publishedAt < $now]"#,
        "8783453745c4d0d211a2dead7aa1182951790a5c640f44a859c94097251def2e",
    ),
    (
        "order_top",
        r#"*[_type == "post"] | order(n desc)[0...20]"#,
        "a3167d79619ddf33476ce3f59f64b3c96132e5be9d2b3afb0ce98c08f5ef236d",
    ),
    (
        "join",
        r#"*[_type == "post"]{_id, title, "author": author->name}"#,
        "48f8c03ea20ce677700f8ee936fefb85aa9ded0ca75fef6a623a168e4c8be4da",
    ),
    (
        "subquery",
        r#"*[_type == "post" && author._ref in *[_type == "author" && n < 5000]._id]"#,
        "c89987c56fde8a55facdc2ddf5843db1dc21999709ce45678d88939703b7ec53",
    ),
    (
        "count",
        r#"count(*[_type == "post" && n > 5000])"#,
        "447512622f9767785e7dac3176232565e58fbf84ec87f783607cfbb95d82375b",
    ),
];

/// `value` with every object's keys sorted, recursively (what the groq-js
/// script hashes).
fn canonical(value: Json) -> Json {
    match value {
        Json::Array(items) => Json::Array(items.into_iter().map(canonical).collect()),
        Json::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            Json::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, canonical(value)))
                    .collect::<Map<_, _>>(),
            )
        }
        other => other,
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Lowercase hex SHA-256 of the canonical JSON text of `value`.
fn digest(value: Value) -> String {
    let text = canonical(Json::from(value)).to_string();
    Sha256::digest(text.as_bytes())
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0xf)]])
        .map(char::from)
        .collect()
}

fn run(query: &Query, source: &MemorySource, cx: &EvalContext) -> Value {
    evaluate(query, source, cx).unwrap_or_else(|e| panic!("{e}"))
}

fn evaluator(c: &mut Criterion) {
    let source = dataset(10_000);
    let mut bench = |name: &str, text: &str, expected: &str, cx: &EvalContext| {
        let query = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let result = digest(run(&query, &source, cx));
        assert_eq!(result, expected, "{name}: result differs from groq-js");
        c.bench_function(&format!("evaluate/{name}"), |b| {
            b.iter(|| run(black_box(&query), &source, cx));
        });
    };
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params
        .insert("now".into(), json!("2022-01-01T00:00:00Z"));
    for (name, text, expected) in WORKLOADS {
        bench(name, text, expected, &cx);
    }
    let spec: References = serde_json::from_str(include_str!(
        "../../../benches/reference/groq-js/references.json"
    ))
    .unwrap();
    bench("references_shared", &spec.shared, &spec.shared_digest, &cx);
    let authors: Vec<_> = source
        .documents()
        .iter()
        .filter_map(Value::as_object)
        .filter(|doc| doc.get("_type").and_then(Value::as_str) == Some("author"))
        .map(|doc| doc.get("_id").and_then(Value::as_str).unwrap())
        .collect();
    for list in spec.lists {
        let ids = authors[..list.authors].repeat(list.copies);
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params.insert("ids".into(), json!(ids));
        let name = format!("references_{}", list.name);
        bench(&name, &spec.query, &list.digest, &cx);
    }
}

/// Both implementations use the first `authors` author ids in dataset order.
#[derive(serde::Deserialize)]
struct References {
    query: String,
    lists: Vec<IdList>,
    shared: String,
    shared_digest: String,
}

#[derive(serde::Deserialize)]
struct IdList {
    name: String,
    authors: usize,
    copies: usize,
    digest: String,
}

/// The read-path perf work of PERF-B, each with its result checked first:
/// `in` against constant lists of 4, 7, 8, 16 and 32 ids (the scan/hash
/// crossover sits at `HASHED_FROM`, 8), `in` against a per-row literal
/// (always scanned: must not regress), and the `filter` workload on four
/// threads sharing one `Query` (no reference count written per row).
fn read_path(c: &mut Criterion) {
    let source = dataset(10_000);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params
        .insert("now".into(), json!("2022-01-01T00:00:00Z"));
    for size in [4, 7, 8, 16, 32] {
        let ids: Vec<String> = (0..size).map(|i| format!("\"missing-{i}\"")).collect();
        let text = format!("count(*[_id in [{}]])", ids.join(", "));
        let query = parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(run(&query, &source, &cx), Value::from(0.0), "{text}");
        c.bench_function(&format!("in/constant_{size}"), |b| {
            b.iter(|| run(black_box(&query), &source, &cx));
        });
    }
    let row = r#"count(*[_type == "post" && "x" in [_id, title, slug.current, publishedAt, _type, _id, title, slug.current, publishedAt]])"#;
    let query = parse(row).unwrap_or_else(|e| panic!("{row}: {e}"));
    assert_eq!(run(&query, &source, &cx), Value::from(0.0), "{row}");
    c.bench_function("in/per_row_literal_9", |b| {
        b.iter(|| run(black_box(&query), &source, &cx));
    });
    let (_, filter, _) = WORKLOADS[0];
    let query = parse(filter).unwrap_or_else(|e| panic!("{filter}: {e}"));
    c.bench_function("evaluate/filter_4_threads", |b| {
        b.iter(|| {
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| run(black_box(&query), &source, &cx));
                }
            });
        });
    });
}

/// Serialising a whole-dataset result (`*`, 10k documents) the way
/// `/data/query` does: straight into capped JSON bytes, checked as a
/// `RawValue` (code audit row 40), against the former `serde_json::Value`
/// copy.
fn serialise(c: &mut Criterion) {
    let source = dataset(10_000);
    let cx = EvalContext::new(DateTime::EPOCH);
    let query = parse("*").unwrap_or_else(|e| panic!("{e}"));
    let value = run(&query, &source, &cx);
    let max = cx.limits.memory.output;
    c.bench_function("serialise/to_json_copy", |b| {
        b.iter(|| serde_json::value::to_raw_value(&black_box(&value).to_json()));
    });
    c.bench_function("serialise/capped_bytes", |b| {
        b.iter(|| {
            let bytes = black_box(&value)
                .to_json_bytes(max, None)
                .unwrap_or_else(|e| panic!("{e}"));
            let text = String::from_utf8(bytes).unwrap_or_else(|e| panic!("{e}"));
            serde_json::value::RawValue::from_string(text)
        });
    });
    // 10k fractional numbers (prices, ratios, coordinates): the float
    // path, which the dataset above (integers only) never takes.
    let numbers = Value::array(
        (0..10_000)
            .map(|i| Value::number(f64::from(i) * 1.37 + 0.001))
            .collect::<Vec<_>>(),
    );
    c.bench_function("serialise/numbers_10k", |b| {
        b.iter(|| {
            black_box(&numbers)
                .to_json_bytes(max, None)
                .unwrap_or_else(|e| panic!("{e}"))
        });
    });
}

/// Compiling a query (`parse`: lex, parse, lower, hoist, fold), which every
/// request does today, next to evaluating it on the rows a pushed-down
/// request hands the evaluator: a 100-document source (50 posts), the size
/// of one Studio page. A proxy for the request path: it leaves out the
/// Postgres round trip, so it overstates compile's share.
fn compile(c: &mut Criterion) {
    for (name, text, _) in WORKLOADS {
        c.bench_function(&format!("compile/{name}"), |b| {
            b.iter(|| parse(black_box(text)).unwrap_or_else(|e| panic!("{e}")));
        });
    }
    let page = dataset(100);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.insert("type".into(), json!("post"));
    cx.params.insert("t0".into(), json!("groq*"));
    cx.params.insert("exclude".into(), json!(["post-2"]));
    for (name, text) in STUDIO {
        c.bench_function(&format!("compile/{name}"), |b| {
            b.iter(|| parse(black_box(text)).unwrap_or_else(|e| panic!("{name}: {e}")));
        });
        let query = parse(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        c.bench_function(&format!("evaluate/{name}_page"), |b| {
            b.iter(|| run(black_box(&query), &page, &cx));
        });
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20);
    targets = evaluator, read_path, serialise, compile, query_cache::query_cache, perf_audit::array_join, perf_audit::deref_paths, perf_audit::bind_params
}
criterion_main!(benches);
