//! `liberty-value` against `serde_json::Value` (today's document type) on
//! Sanity-shaped documents: parse, clone, edit keeping the original,
//! equality and serialization. Moved from the document value spike
//! (`benches/doc-spike`, representation `rope-smol`).
//!
//! ```text
//! cargo bench -p liberty-value --bench value [-- <filter>]
//! ```
//!
//! Parity is asserted before any timing: both types give the same document
//! after each patch, and the original stays untouched.

mod apply;
mod fixture;
mod ops;

use std::hint::black_box;
use std::time::Duration;

use criterion::{BatchSize, Criterion};
use liberty_value::Value;

use crate::fixture::Workload;
use crate::ops::Ops;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let mut c = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
        .configure_from_args();
    for w in fixture::all() {
        let ops = Ops::of(&w);
        ops.assert_parity(&w);
        value(&mut c, &w, &ops);
        json(&mut c, &w);
    }
    c.final_summary();
}

fn value(c: &mut Criterion, w: &Workload, ops: &Ops) {
    let id = |op: &str| format!("{}/{op}/liberty-value", w.name);
    let doc: Value = w.text.parse().expect("fixture parses");
    let mut edited = doc.clone();
    apply::value(&mut edited, &ops.one);
    let unshared = Value::try_from(&w.json).expect("converts");

    c.bench_function(&id("parse"), |b| {
        b.iter(|| black_box(&w.text).parse::<Value>());
    });
    c.bench_function(&id("clone"), |b| b.iter(|| black_box(&doc).clone()));
    c.bench_function(&id("set_one_keep_original"), |b| {
        b.iter(|| {
            let mut next = black_box(&doc).clone();
            apply::value(&mut next, &ops.one);
            next
        });
    });
    c.bench_function(&id("set_one_owned"), |b| {
        b.iter_batched(
            || Value::try_from(&w.json).expect("converts"),
            |mut owned| {
                apply::value(&mut owned, &ops.one);
                owned
            },
            BatchSize::LargeInput,
        );
    });
    c.bench_function(&id("patch51_keep_original"), |b| {
        b.iter(|| {
            let mut next = black_box(&doc).clone();
            apply::value(&mut next, &ops.many);
            next
        });
    });
    c.bench_function(&id("equal_after_set_one"), |b| {
        b.iter(|| black_box(&doc).same_as(black_box(&edited)));
    });
    c.bench_function(&id("equal_unshared_copy"), |b| {
        b.iter(|| black_box(&doc).same_as(black_box(&unshared)));
    });
    serialize(c, &doc, id);
}

fn serialize(c: &mut Criterion, doc: &Value, id: impl Fn(&str) -> String) {
    c.bench_function(&id("serialize"), |b| {
        b.iter(|| black_box(doc).to_json_string());
    });
    c.bench_function(&id("serialize_without_nul"), |b| {
        b.iter(|| black_box(doc).to_json_string_without_nul());
    });
    c.bench_function(&id("serialize_bytes"), |b| {
        b.iter(|| {
            let mut out = Vec::new();
            black_box(doc).write_json(&mut out);
            out
        });
    });
    c.bench_function(&id("serialize_serde_js"), |b| {
        b.iter(|| {
            let mut out = Vec::new();
            let mut serializer =
                serde_json::Serializer::with_formatter(&mut out, liberty_value::JsFormatter);
            serde::Serialize::serialize(black_box(doc), &mut serializer).map(|()| out)
        });
    });
}

fn json(c: &mut Criterion, w: &Workload) {
    let id = |op: &str| format!("{}/{op}/serde_json", w.name);
    let doc = &w.json;
    let mut edited = doc.clone();
    apply::json(&mut edited, &w.one);
    let unshared = doc.clone();

    c.bench_function(&id("parse"), |b| {
        b.iter(|| serde_json::from_str::<serde_json::Value>(black_box(&w.text)));
    });
    c.bench_function(&id("clone"), |b| b.iter(|| black_box(doc).clone()));
    c.bench_function(&id("set_one_keep_original"), |b| {
        b.iter(|| {
            let mut next = black_box(doc).clone();
            apply::json(&mut next, &w.one);
            next
        });
    });
    c.bench_function(&id("set_one_owned"), |b| {
        b.iter_batched(
            || doc.clone(),
            |mut owned| {
                apply::json(&mut owned, &w.one);
                owned
            },
            BatchSize::LargeInput,
        );
    });
    c.bench_function(&id("patch51_keep_original"), |b| {
        b.iter(|| {
            let mut next = black_box(doc).clone();
            apply::json(&mut next, &w.many);
            next
        });
    });
    c.bench_function(&id("equal_after_set_one"), |b| {
        b.iter(|| black_box(doc) == black_box(&edited));
    });
    c.bench_function(&id("equal_unshared_copy"), |b| {
        b.iter(|| black_box(doc) == black_box(&unshared));
    });
    c.bench_function(&id("serialize"), |b| {
        b.iter(|| serde_json::to_string(black_box(doc)));
    });
}
