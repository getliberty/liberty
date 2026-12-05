//! Micro-benchmarks of the value model and operator semantics.
//!
//! Inputs are generated deterministically so runs compare across machines and
//! with the groq-js equivalents (same shapes, same sizes).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_groq::{DateTime, MatchPattern, PathPattern, Value, equal, total_compare};

/// A small deterministic generator (64-bit LCG, high bits).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u32::try_from(self.0 >> 40).expect("the top 24 bits fit in a u32")
    }

    /// One of `items`, chosen by the next value.
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let index = usize::try_from(self.next()).expect("a u32 fits in a usize on 64-bit hosts");
        &items[index % items.len()]
    }
}

// Results of the groq-js equivalents on the same inputs: the benchmarks
// check they compute the same thing before timing it.
const GROQ_JS_EQUAL_PAIRS: usize = 611;
const GROQ_JS_DRAFTS: usize = 33_346;
const GROQ_JS_MATCHES: usize = 3_693;

const WORDS: [&str; 12] = [
    "hello", "world", "lorem", "ipsum", "dolor", "sit", "amet", "help", "bar", "foo", "groq",
    "lake",
];

fn mixed_values(count: usize) -> Vec<Value> {
    let mut rng = Lcg(1);
    (0..count)
        .map(|_| {
            let n = rng.next();
            match n % 5 {
                0 => Value::from(f64::from(n % 1_000)),
                1 => Value::from(format!("s{}", n % 1_000)),
                2 => Value::from(n.is_multiple_of(2)),
                3 => DateTime::from_millis(i64::from(n) * 1_000).map_or(Value::Null, Value::from),
                _ => Value::Null,
            }
        })
        .collect()
}

fn document_ids(count: usize) -> Vec<String> {
    let mut rng = Lcg(2);
    (0..count)
        .map(|_| {
            let n = rng.next();
            if n.is_multiple_of(3) {
                format!("drafts.doc-{n:08x}")
            } else {
                format!("doc-{n:08x}")
            }
        })
        .collect()
}

fn titles(count: usize) -> Vec<Value> {
    let mut rng = Lcg(3);
    (0..count)
        .map(|_| {
            let words: Vec<&str> = (0..8).map(|_| *rng.pick(&WORDS)).collect();
            Value::from(words.join(" "))
        })
        .collect()
}

/// Strings over characters on both sides of the UTF-8/UTF-16 order split
/// (Latin, CJK, U+E000..U+FFFF and astral emoji): the worst case for string
/// order, where most comparisons reach a non-ASCII difference.
fn wide_strings(count: usize) -> Vec<Value> {
    const CHARS: [char; 8] = ['a', 'é', '中', '\u{E000}', '\u{FFFD}', '😀', '𝄞', 'z'];
    let mut rng = Lcg(4);
    (0..count)
        .map(|_| {
            let text: String = (0..12).map(|_| *rng.pick(&CHARS)).collect();
            Value::from(text)
        })
        .collect()
}

fn string_order(c: &mut Criterion) {
    for (name, values) in [
        ("10k titles", titles(10_000)),
        ("10k wide strings", wide_strings(10_000)),
    ] {
        c.bench_function(&format!("sort strings by total order, {name}"), |b| {
            b.iter(|| {
                let mut sorted = values.clone();
                sorted.sort_by(total_compare);
                black_box(sorted)
            });
        });
    }
}

fn equality_and_order(c: &mut Criterion) {
    let values = mixed_values(10_000);
    let equal_pairs = values.windows(2).filter(|p| equal(&p[0], &p[1])).count();
    assert_eq!(equal_pairs, GROQ_JS_EQUAL_PAIRS);
    c.bench_function("equal adjacent pairs, 10k values", |b| {
        b.iter(|| {
            values
                .windows(2)
                .filter(|pair| equal(&pair[0], &pair[1]))
                .count()
        });
    });
    c.bench_function("sort by total order, 10k values", |b| {
        b.iter(|| {
            let mut sorted = values.clone();
            sorted.sort_by(total_compare);
            black_box(sorted)
        });
    });
}

/// `_id == $id` over a scan and adjacent-title equality: string `==` with
/// mostly unequal operands of equal and different lengths.
fn string_equality(c: &mut Criterion) {
    let texts = document_ids(10_000);
    // A fresh string, not a clone of the element: no shared `Arc`.
    let wanted = Value::from(texts[5_000].clone());
    let ids: Vec<Value> = texts.into_iter().map(Value::from).collect();
    let titles = titles(10_000);
    let count_by_text = |values: &[Value], wanted: &Value| {
        values
            .iter()
            .filter(|value| value.as_str() == wanted.as_str())
            .count()
    };
    assert_eq!(
        ids.iter().filter(|id| equal(id, &wanted)).count(),
        count_by_text(&ids, &wanted)
    );
    c.bench_function("string == one id over 10k ids", |b| {
        b.iter(|| {
            ids.iter()
                .filter(|id| equal(id, black_box(&wanted)))
                .count()
        });
    });
    c.bench_function("string == adjacent pairs, 10k titles", |b| {
        b.iter(|| {
            titles
                .windows(2)
                .filter(|pair| equal(&pair[0], &pair[1]))
                .count()
        });
    });
}

fn path_matching(c: &mut Criterion) {
    let ids = document_ids(100_000);
    let pattern = PathPattern::new("drafts.**");
    assert_eq!(
        ids.iter().filter(|id| pattern.matches(id)).count(),
        GROQ_JS_DRAFTS
    );
    c.bench_function("path drafts.** over 100k ids", |b| {
        b.iter(|| ids.iter().filter(|id| pattern.matches(id)).count());
    });
}

fn text_matching(c: &mut Criterion) {
    let titles = titles(10_000);
    let pattern = MatchPattern::new(&Value::from("hel* bar"));
    let matched = titles
        .iter()
        .filter(|title| pattern.as_ref().is_some_and(|p| p.matches(title)))
        .count();
    assert_eq!(matched, GROQ_JS_MATCHES);
    c.bench_function("match 'hel* bar' over 10k titles", |b| {
        b.iter(|| {
            titles
                .iter()
                .filter(|title| pattern.as_ref().is_some_and(|p| p.matches(title)))
                .count()
        });
    });
}

criterion_group!(
    benches,
    equality_and_order,
    string_order,
    string_equality,
    path_matching,
    text_matching
);
criterion_main!(benches);
