//! `OriginSet::decide` per request, against the API's current lookup (a
//! `BTreeSet<String>` of exact origins per project) and a scan of the rules
//! one by one. Run: `cargo bench -p liberty-manage --bench cors`.

use std::collections::BTreeSet;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use http::HeaderValue;
use liberty_manage::cors::{CorsDecision, CorsOrigin, CorsRule, OriginSet};

/// A busy project: 32 exact origins (previews, staging, local ports) and
/// 4 wildcard origins.
fn rules() -> Vec<CorsRule> {
    let exact = (0..32).map(|i| format!("https://preview-{i}.studio.example.com"));
    let patterns = [
        "https://*.vercel.app",
        "https://*.netlify.app",
        "http://localhost:*",
        "https://*.example.org",
    ];
    exact
        .chain(patterns.iter().map(|p| (*p).to_owned()))
        .map(|text| {
            let origin = CorsOrigin::parse(&text).unwrap_or_else(|error| panic!("{error}"));
            CorsRule::new(origin, true).unwrap_or_else(|error| panic!("{error}"))
        })
        .collect()
}

fn decide(c: &mut Criterion) {
    let rules = rules();
    let set = OriginSet::new(rules.clone());
    let singles: Vec<OriginSet> = rules.iter().map(|r| OriginSet::new([r.clone()])).collect();
    let strings: BTreeSet<String> = rules.iter().map(|r| r.origin().to_string()).collect();
    let mut group = c.benchmark_group("cors/decide");
    for (name, origin) in [
        ("exact", "https://preview-17.studio.example.com"),
        ("pattern", "http://localhost:3333"),
        ("miss", "https://evil.example.net"),
    ] {
        let header = HeaderValue::from_static(origin);
        group.bench_function(format!("origin_set/{name}"), |b| {
            b.iter(|| set.decide(black_box(&header)));
        });
        group.bench_function(format!("rule_scan/{name}"), |b| {
            b.iter(|| {
                singles
                    .iter()
                    .map(|single| single.decide(black_box(&header)))
                    .find(|decision| *decision != CorsDecision::Deny)
            });
        });
        group.bench_function(format!("btreeset_exact_only/{name}"), |b| {
            b.iter(|| {
                black_box(&header)
                    .to_str()
                    .is_ok_and(|text| strings.contains(text))
            });
        });
    }
    group.finish();
}

criterion_group!(benches, decide);
criterion_main!(benches);
