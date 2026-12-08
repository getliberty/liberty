//! Pushdown CPU costs without a database: planning the Studio list shape
//! (`*[_type == $t] | order(_updatedAt desc) [0...50]`, drafts
//! perspective) and the Rust overlay (the reference semantics) over 1k
//! stored rows. Database round trips are measured by the read-path bench
//! (`benches/read-path`), not here.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_core::Perspective;
use liberty_groq::{
    AttrPath, CompareOp, Constraint, Direction, Key, OrderKey, Residual, Scalar, ScanRequest,
    Slice, Value,
};
use liberty_store::{PushdownPlanner, ReadAccess, ScanView, SqlPlanner, overlay};
use serde_json::json;

fn studio_list() -> ScanRequest {
    ScanRequest {
        constraints: vec![Constraint::Compare {
            path: AttrPath::new(vec![Key::from("_type")]),
            op: CompareOp::Eq,
            value: Scalar::String(Arc::from("post")),
        }],
        residual: Residual::None,
        order: vec![OrderKey {
            path: AttrPath::new(vec![Key::from("_updatedAt")]),
            direction: Direction::Desc,
        }],
        slice: Some(Slice { start: 0, end: 50 }),
    }
}

/// 1k stored rows: 500 published, 300 drafts of them, 200 release versions.
fn stored() -> Vec<Value> {
    (0..1000)
        .map(|i| {
            let id = match i {
                0..500 => format!("doc{i}"),
                500..800 => format!("drafts.doc{}", i - 500),
                _ => format!("versions.r1.doc{}", i - 800),
            };
            Value::from(json!({"_id": id, "_type": "post", "title": format!("title {i}")}))
        })
        .collect()
}

fn benches(c: &mut Criterion) {
    let view = ScanView::new(1, &Perspective::Drafts, ReadAccess::All);
    let request = studio_list();
    let planner = SqlPlanner::default();
    let plan = planner.plan(&request, &view);
    assert!(
        plan.coverage.sliced(),
        "the Studio list shape is pushed exactly"
    );
    c.bench_function("plan studio list (drafts)", |b| {
        b.iter(|| planner.plan(black_box(&request), black_box(&view)));
    });

    let rows = stored();
    let stack: Perspective = "r1,drafts".parse().expect("a valid perspective");
    let presented = overlay(rows.clone(), &stack, &ReadAccess::All).expect("valid ids");
    assert_eq!(presented.len(), 500, "one document per base id");
    c.bench_function("rust overlay 1k rows (r1,drafts)", |b| {
        b.iter(|| overlay(black_box(rows.clone()), &stack, &ReadAccess::All));
    });
}

criterion_group!(pushdown, benches);
criterion_main!(pushdown);
