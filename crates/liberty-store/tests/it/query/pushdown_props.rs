//! Pushdown on/off equals the Rust oracle (task R2).
//!
//! Scan level, independent of the evaluator: random documents (shared base
//! ids across published, draft and two release variants; mixed-type and
//! nested fields; missing values) × random scan requests (constraint
//! trees, 0–2 order keys, slices, residual flag) × perspectives × access.
//! The oracle is the Rust overlay, then `Constraint::matches`, a stable
//! sort by `total_compare`, then the slice; each source's scan is
//! *completed* with exactly the steps its guarantee left to the evaluator.

use std::cmp::Ordering;
use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{
    AttrPath, CompareOp, Constraint, Direction, DocumentSource, Key, OrderKey, PathPattern,
    Residual, Scalar, ScanRequest, Slice, Value, total_compare,
};
use liberty_store::{ReadAccess, Store, overlay};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::runtime::Handle;

use super::dataset::{Fixture, open_blocking, proptest, with_system};

const BASES: [&str; 4] = ["a", "b", "c", "d"];
const VARIANTS: [&str; 4] = ["", "drafts.", "versions.rA.", "versions.rB."];
pub(super) const PERSPECTIVES: [&str; 6] =
    ["raw", "published", "drafts", "rA,drafts", "rB,rA", "rA"];
const PATHS: [&[&str]; 10] = [
    &["n"],
    &["s"],
    &["o", "x"],
    &["_id"],
    &["_type"],
    &["_originalId"],
    &["_updatedAt"],
    &["a-b"],
    &["_id", "x"],
    &["missing"],
];

/// Stored strings and bounds that sort apart by code point and by UTF-16
/// code unit (GROQ's string order): U+FFFD and U+E000 against 😀.
const UTF16: [&str; 4] = ["😀", "\u{FFFD}", "\u{E000}", "t\u{FFFD}"];

/// `IdMatches` patterns: prefix ranges, wildcards, release paths.
const PATTERNS: [&str; 7] = [
    "drafts.**",
    "a",
    "*",
    "versions.*.a",
    "**",
    "a.b*",
    "versions.rA.*",
];

fn json_value() -> impl Strategy<Value = Json> {
    prop_oneof![
        Just(json!(null)),
        any::<bool>().prop_map(Json::from),
        (-2i64..3).prop_map(Json::from),
        Just(json!(1.5)),
        select(["a", "b", "", "é", "😀", "t1"].as_slice()).prop_map(Json::from),
        select(UTF16.as_slice()).prop_map(Json::from),
        Just(json!([1])),
        Just(json!({})),
        select(["a", "b", "é"].as_slice()).prop_map(|id| json!([{"_ref": id}])),
    ]
}

pub(super) fn document() -> impl Strategy<Value = Json> {
    let fields = (
        select(["t1", "t2", "t😀", "t\u{FFFD}"].as_slice()),
        select(["2026-01-01", "2026-01-02", "2026-01-03"].as_slice()),
        proptest::option::of(json_value()),
        proptest::option::of(json_value()),
        proptest::option::of(json_value()),
        proptest::bool::weighted(0.15),
    );
    (
        select(BASES.as_slice()),
        select(VARIANTS.as_slice()),
        fields,
    )
        .prop_map(|(base, variant, (kind, updated, n, s, x, delete))| {
            let id = format!("{variant}{base}");
            let mut doc = json!({"_type": kind, "_updatedAt": updated});
            for (name, value) in [("n", n), ("s", s)] {
                if let Some(value) = value {
                    doc[name] = value;
                }
            }
            if let Some(x) = x {
                doc["o"] = json!({"x": x});
            }
            if delete && !variant.is_empty() {
                doc["_system"] = json!({"delete": true});
            }
            with_system(&id, doc)
        })
}

fn attr(keys: &[&str]) -> AttrPath {
    AttrPath::new(keys.iter().map(|k| Key::from(*k)).collect())
}

fn strings(options: &'static [&'static str]) -> impl Strategy<Value = Vec<Arc<str>>> {
    proptest::sample::subsequence(options, 0..=options.len())
        .prop_map(|names| names.into_iter().map(Arc::from).collect())
}

fn constraint() -> impl Strategy<Value = Constraint> {
    let scalar = prop_oneof![
        Just(Scalar::Null),
        any::<bool>().prop_map(Scalar::Bool),
        select([0.0, 1.0, 1.5, -1.0, f64::NAN].as_slice()).prop_map(Scalar::Number),
        select(["a", "b", "", "t1", "2026-01-02", "c"].as_slice())
            .prop_map(|s| Scalar::String(Arc::from(s))),
        select(UTF16.as_slice()).prop_map(|s| Scalar::String(Arc::from(s))),
    ];
    let op = select(
        [
            CompareOp::Eq,
            CompareOp::NotEq,
            CompareOp::Lt,
            CompareOp::LtEq,
            CompareOp::Gt,
            CompareOp::GtEq,
        ]
        .as_slice(),
    );
    let path = select(PATHS.as_slice()).prop_map(attr);
    let leaf = prop_oneof![
        strings(&["t1", "t3"]).prop_map(Constraint::TypeIn),
        strings(&["a", "drafts.b", "versions.rA.c", "c"]).prop_map(Constraint::IdIn),
        select(PATTERNS.as_slice())
            .prop_map(|p| Constraint::IdMatches(Arc::new(PathPattern::new(p)))),
        (path.clone(), op, scalar).prop_map(|(path, op, value)| Constraint::Compare {
            path,
            op,
            value
        }),
        path.prop_map(Constraint::Defined),
        strings(&["a", "b"]).prop_map(Constraint::References),
    ];
    leaf.prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            inner.clone().prop_map(|c| Constraint::Not(Box::new(c))),
            proptest::collection::vec(inner.clone(), 0..3).prop_map(Constraint::And),
            proptest::collection::vec(inner, 0..3).prop_map(Constraint::Or),
        ]
    })
}

fn request() -> impl Strategy<Value = ScanRequest> {
    let key = (select(PATHS.as_slice()), any::<bool>()).prop_map(|(path, descending)| OrderKey {
        path: attr(path),
        direction: if descending {
            Direction::Desc
        } else {
            Direction::Asc
        },
    });
    let slice = (0usize..3, 0usize..4).prop_map(|(start, len)| Slice {
        start,
        end: start + len,
    });
    (
        proptest::collection::vec(constraint(), 0..3),
        prop_oneof![Just(Residual::None), Just(Residual::Some)],
        proptest::collection::vec(key, 0..3),
        proptest::option::of(slice),
    )
        .prop_map(|(constraints, residual, order, slice)| ScanRequest {
            constraints,
            residual,
            order,
            slice,
        })
}

/// GROQ's stable `order()` over `docs`.
fn sort(docs: &mut [Value], order: &[OrderKey]) {
    const NULL: &Value = &Value::Null;
    docs.sort_by(|a, b| {
        order
            .iter()
            .map(|key| {
                let ordering = total_compare(
                    key.path.get(a).unwrap_or(NULL),
                    key.path.get(b).unwrap_or(NULL),
                );
                key.direction.apply(ordering)
            })
            .find(|ordering| *ordering != Ordering::Equal)
            .unwrap_or(Ordering::Equal)
    });
}

fn slice(docs: Vec<Value>, slice: Option<Slice>) -> Vec<Value> {
    match slice {
        Some(Slice { start, end }) => docs.into_iter().take(end).skip(start).collect(),
        None => docs,
    }
}

fn text(docs: &[Value]) -> Vec<String> {
    docs.iter().map(|doc| doc.to_json().to_string()).collect()
}

/// The evaluator's view of a scan: the source's rows plus whatever the
/// guarantee did not cover.
pub(super) fn complete(source: &dyn DocumentSource, request: &ScanRequest) -> Vec<String> {
    let scan = source.scan(request).unwrap_or_else(|e| panic!("{e}"));
    let guarantee = scan.guarantee;
    let mut docs: Vec<Value> = scan
        .docs
        .map(|doc| doc.unwrap_or_else(|e| panic!("{e}")))
        .collect();
    if !guarantee.filtered() {
        docs.retain(|doc| request.constraints.iter().all(|c| c.matches(doc)));
    }
    if !guarantee.ordered() {
        sort(&mut docs, &request.order);
    }
    if !guarantee.sliced() {
        docs = slice(docs, request.slice);
    }
    text(&docs)
}

/// The Rust reference result of `request`.
pub(super) fn oracle(
    stored: &[Json],
    perspective: &Perspective,
    access: &ReadAccess,
    request: &ScanRequest,
) -> Vec<String> {
    let mut docs = overlay(
        stored.iter().map(Value::from).collect(),
        perspective,
        access,
    )
    .unwrap();
    docs.retain(|doc| request.constraints.iter().all(|c| c.matches(doc)));
    sort(&mut docs, &request.order);
    text(&slice(docs, request.slice))
}

fn run(
    store: &Store,
    fixture: &Fixture,
    p: &Perspective,
    access: &ReadAccess,
    r: &ScanRequest,
) -> Vec<String> {
    let source = open_blocking(store, &fixture.dataset, p, access.clone());
    complete(&source, r)
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn pushdown_on_and_off_equal_the_oracle(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Arc::new(Fixture::new(pool, connect).await);
    let runtime = Handle::current();
    let case = || {
        let access = prop_oneof![
            4 => Just(ReadAccess::All),
            2 => Just(ReadAccess::PublicRootIds),
            1 => Just(ReadAccess::Nothing),
        ];
        (
            proptest::collection::vec(document(), 0..10),
            select(PERSPECTIVES.as_slice()),
            access,
            proptest::collection::vec(request(), 1..6),
        )
    };
    proptest(512, case, move |(docs, perspective, access, requests)| {
        let mut docs = docs;
        docs.sort_by(|a, b| a["_id"].as_str().cmp(&b["_id"].as_str()));
        docs.dedup_by(|a, b| a["_id"] == b["_id"]);
        runtime.block_on(async {
            fixture.clear().await;
            fixture.insert(&docs).await;
        });
        let perspective: Perspective = perspective.parse().unwrap();
        for request in &requests {
            let expected = oracle(&docs, &perspective, &access, request);
            let on = run(&fixture.on, &fixture, &perspective, &access, request);
            prop_assert_eq!(&on, &expected, "pushdown on: {:?}", request);
            let off = run(&fixture.off, &fixture, &perspective, &access, request);
            prop_assert_eq!(&off, &expected, "pushdown off: {:?}", request);
        }
        Ok(())
    })
    .await;
}
