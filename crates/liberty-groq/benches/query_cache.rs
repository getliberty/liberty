//! The compiled-query cache (`QueryCache`) against compiling each request
//! (`parse_in`, what the read path did before it), on the Studio texts
//! (`studio`): a repeated text (a hit), and a stream of unique
//! texts (a miss that compiles, inserts and, once full, evicts), to show
//! what the cache costs a unique query. The bytes an entry holds are
//! measured with the allocator in `tests/it/query_cache/weight.rs`.

use std::hint::black_box;

use criterion::{BatchSize, Criterion};
use liberty_core::{Limits, ProjectId};
use liberty_groq::{DateTime, EvalContext, ParseOptions, QueryCache, parse_in};

use super::studio::STUDIO;

/// The `query_cache/` group.
pub(crate) fn query_cache(c: &mut Criterion) {
    let cx = EvalContext::new(DateTime::EPOCH);
    let options = ParseOptions::default();
    let project: ProjectId = "p1".parse().expect("a project id");
    for (name, text) in STUDIO {
        let cache = QueryCache::new(Limits::DEFAULT.query_cache);
        cache
            .compile(&project, text, &options, &cx)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        c.bench_function(&format!("query_cache/compile/{name}"), |b| {
            b.iter(|| parse_in(black_box(text), &options, &cx).unwrap_or_else(|e| panic!("{e}")));
        });
        c.bench_function(&format!("query_cache/hit/{name}"), |b| {
            b.iter(|| {
                cache
                    .compile(&project, black_box(text), &options, &cx)
                    .unwrap_or_else(|e| panic!("{e}"))
            });
        });
        // Unique texts: the same query with a different trailing comment.
        let mut serial = 0_u64;
        let mut unique = || {
            serial += 1;
            format!("{text} // {serial}")
        };
        c.bench_function(&format!("query_cache/unique_compile/{name}"), |b| {
            b.iter_batched(
                &mut unique,
                |text| parse_in(&text, &options, &cx).unwrap_or_else(|e| panic!("{e}")),
                BatchSize::SmallInput,
            );
        });
        c.bench_function(&format!("query_cache/unique_miss/{name}"), |b| {
            b.iter_batched(
                &mut unique,
                |text| {
                    cache
                        .compile(&project, &text, &options, &cx)
                        .unwrap_or_else(|e| panic!("{e}"))
                },
                BatchSize::SmallInput,
            );
        });
    }
}
