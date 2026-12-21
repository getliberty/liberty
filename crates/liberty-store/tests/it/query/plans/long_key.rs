//! Orders over `index_ddl`'s split sort-key indexes (audit
//! `store/long-sort-key-index`): a value of any length is written, the
//! short keys are read in index order through a Merge Append, and the
//! split order equals the Rust oracle over keys on both sides of the bound.

use std::sync::Arc;

use liberty_core::{KeyColumnBounds, Perspective};
use liberty_groq::{CompareOp, Direction, OrderKey, Residual, Scalar, ScanRequest, Slice};
use liberty_store::{Coverage, ReadAccess, SortKeyIndexes, Store, index_ddl};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::runtime::Handle;

use super::super::dataset::{Fixture, open_blocking, proptest, with_system};
use super::super::pushdown_props::{complete, oracle};
use super::cases::{
    Case, assert_split_order, bulk, compare, list, order, outcome, path, split_planner, string,
};

/// Creates the split indexes of `order(key)`, then `ANALYZE` (their
/// statistics); the registry a store reads them through.
async fn create_split_indexes(fixture: &Fixture, name: &str, key: &OrderKey) -> SortKeyIndexes {
    let index = index_ddl(name, key).unwrap();
    let ddl = index.statements();
    assert_eq!(ddl.len(), 3, "{ddl:?}");
    // One by one: a concurrent build refuses a transaction.
    for sql in ddl.iter().map(String::as_str).chain(["ANALYZE documents"]) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&fixture.pool)
            .await
            .unwrap();
    }
    SortKeyIndexes::new([&index])
}

/// `len` characters that no compression shrinks much (a fixed
/// pseudo-random walk over 64 characters), after `lead`.
fn incompressible(lead: &str, len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut text = lead.to_owned();
    text.extend((0..len).map(|_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        char::from(ALPHABET[usize::try_from(state % 64).unwrap()])
    }));
    text
}

/// A title longer than a B-tree index row holds (3,300 incompressible
/// characters: `index row size 3336 exceeds btree version 4 maximum 2704`
/// under an index of the whole key) is written, and the split order puts
/// it first (`a…` before every `title …`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn long_value_under_split_indexes_is_written_and_ordered(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let indexes =
        create_split_indexes(&fixture, "documents_type_title", &order("title", false)).await;
    let long = json!({"_type": "t3", "title": incompressible("a", 3300)});
    fixture.insert(&[with_system("long", long)]).await;
    let case = Case {
        planner: Some(split_planner(indexes)),
        ..Case::raw(list(vec![], order("title", false)))
    };
    let outcome = outcome(&fixture, case).await;
    assert_eq!(outcome.coverage, Coverage::Exact);
    assert!(outcome.sql.contains("UNION ALL"), "{}", outcome.sql);
}

/// The widest row the write path admits fits the key index: a `_type` of
/// `MAX_TYPE_BYTES`, an id of 128 characters and a key of exactly
/// `MAX_SORT_KEY_BYTES`, all incompressible, so the bound derived in
/// `KeyColumnBounds` holds on this PostgreSQL; a `_type` 8 bytes longer
/// does not fit (audit `store/unbounded-btree-key-columns`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn widest_admitted_row_fits_the_key_index(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    create_split_indexes(&fixture, "documents_type_title", &order("title", false)).await;
    let id = incompressible("i", 127).replace('+', "-").replace('/', "_");
    // A string's key is 2 bytes plus its text.
    let title = incompressible("", KeyColumnBounds::MAX_SORT_KEY_BYTES - 2);
    let insert = |extra: usize| {
        let kind = incompressible("", KeyColumnBounds::MAX_TYPE_BYTES + extra);
        let body = with_system(&id, json!({"_type": kind, "title": title})).to_string();
        sqlx::query(
            "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
             SELECT $1, $2, b::jsonb ->> '_type', b::jsonb ->> '_rev', b,
                    liberty_sql.shadow(b::jsonb), now(), now() FROM (SELECT $3::text AS b) t",
        )
        .bind(fixture.dataset.id)
        .bind(id.clone())
        .bind(body)
        .execute(&fixture.pool)
    };
    let too_wide = insert(8).await.unwrap_err().to_string();
    assert!(too_wide.contains("index row size"), "{too_wide}");
    insert(0).await.unwrap();
    let key_bytes: i32 = sqlx::query_scalar(
        "SELECT liberty_sql.groq_sort_key_bytes((body::jsonb) -> 'title') FROM documents",
    )
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(
        usize::try_from(key_bytes).unwrap(),
        KeyColumnBounds::MAX_SORT_KEY_BYTES,
        "the row is in the key index, not the long branch"
    );
}

/// The short branch reads the key index in order (custom and generic
/// plans), in the raw perspective and under the drafts overlay's candidate
/// filter (whose presented-id tie-break may add an Incremental Sort).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn short_keys_read_their_index_in_order(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let indexes =
        create_split_indexes(&fixture, "documents_type_title", &order("title", true)).await;
    for perspective in [Perspective::Raw, Perspective::Drafts] {
        let case = Case {
            perspective,
            planner: Some(split_planner(indexes.clone())),
            ..Case::raw(list(vec![], order("title", true)))
        };
        let outcome = outcome(&fixture, case).await;
        assert_eq!(outcome.coverage, Coverage::Exact);
        assert_split_order(&outcome.plan, "documents_type_title");
        assert_split_order(&outcome.generic_plan, "documents_type_title");
    }
}

/// A key the store has no split indexes for, or a scan of more than one
/// type (which the indexes cannot serve), is one plain `ORDER BY`.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn only_indexed_single_type_orders_split(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let sql = |planner, request| {
        let case = Case {
            planner,
            ..Case::raw(request)
        };
        let fixture = &fixture;
        async move { outcome(fixture, case).await.sql }
    };
    let by_title = list(vec![], order("title", false));
    assert!(!sql(None, by_title.clone()).await.contains("UNION ALL"));
    let registry = |key: &str| {
        let index = index_ddl(&format!("by_{key}"), &order(key, false)).unwrap();
        Some(split_planner(SortKeyIndexes::new([&index])))
    };
    let other_key = registry("n");
    assert!(!sql(other_key, by_title.clone()).await.contains("UNION ALL"));
    let any_type = ScanRequest {
        constraints: vec![compare(&["n"], CompareOp::Gt, Scalar::Number(5.0))],
        ..by_title
    };
    let indexed = registry("title");
    assert!(!sql(indexed, any_type).await.contains("UNION ALL"));
}

/// A stored `s`: strings on both sides of the bound
/// (`KeyColumnBounds::MAX_SORT_KEY_BYTES` key bytes, a key being 2 bytes
/// plus the UTF-8 text), long strings that share a long prefix, short
/// strings, numbers, null, or missing.
fn value() -> impl Strategy<Value = Option<Json>> {
    let bound = KeyColumnBounds::MAX_SORT_KEY_BYTES - 2;
    let lead = select(vec![
        0usize,
        bound - 8,
        bound - 1,
        bound,
        bound + 1,
        bound + 1000,
    ]);
    let tail = proptest::collection::vec(select(['a', 'b', '😀', 'é'].as_slice()), 0..3);
    let text = (lead, tail).prop_map(|(lead, tail)| {
        let mut text = "a".repeat(lead);
        text.extend(tail);
        Json::from(text)
    });
    prop_oneof![
        6 => text.prop_map(Some),
        1 => (-2i64..3).prop_map(|n| Some(Json::from(n))),
        1 => Just(Some(Json::Null)),
        1 => Just(None),
    ]
}

fn documents() -> impl Strategy<Value = Vec<Json>> {
    let doc = (
        select(["a", "b", "c", "d", "e"].as_slice()),
        select(["", "drafts."].as_slice()),
        value(),
    )
        .prop_map(|(base, variant, s)| {
            let mut doc = json!({"_type": "t"});
            if let Some(s) = s {
                doc["s"] = s;
            }
            with_system(&format!("{variant}{base}"), doc)
        });
    proptest::collection::vec(doc, 0..10).prop_map(|mut docs| {
        docs.sort_by(|a, b| a["_id"].as_str().cmp(&b["_id"].as_str()));
        docs.dedup_by(|a, b| a["_id"] == b["_id"]);
        docs
    })
}

fn request() -> impl Strategy<Value = ScanRequest> {
    let slice = proptest::option::of((0usize..4, 0usize..6)).prop_map(|bounds| {
        bounds.map(|(start, count)| Slice {
            start,
            end: start + count,
        })
    });
    (any::<bool>(), slice).prop_map(|(descending, slice)| ScanRequest {
        constraints: vec![compare(&["_type"], CompareOp::Eq, string("t"))],
        residual: Residual::None,
        order: vec![OrderKey {
            path: path(&["s"]),
            direction: if descending {
                Direction::Desc
            } else {
                Direction::Asc
            },
        }],
        slice,
    })
}

/// The split order equals the Rust oracle over mixed long
/// and short keys, both directions, sliced or not, in three perspectives,
/// with full or public-only access, and with a second dataset holding
/// other documents under the same ids: each branch keeps the dataset and
/// access scoping of the one `ORDER BY` it replaces. The indexes are
/// built ascending, so only an ascending order reads them (a descending
/// one is sorted by the evaluator, `index_use`), and the result is the
/// oracle's either way.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn split_order_equals_the_oracle(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Arc::new(Fixture::new(pool, connect).await);
    let indexes = create_split_indexes(&fixture, "documents_type_s", &order("s", false)).await;
    let split: Store = fixture.on.clone().with_indexes(indexes);
    let other = fixture
        .create_datasets(&["other".to_owned()])
        .await
        .remove(0);
    let runtime = Handle::current();
    let case = || {
        let perspectives = select(["raw", "published", "drafts"].as_slice());
        let access = select([ReadAccess::All, ReadAccess::PublicRootIds].as_slice());
        (documents(), documents(), perspectives, access, request())
    };
    proptest(
        128,
        case,
        move |(docs, other_docs, perspective, access, request)| {
            runtime.block_on(async {
                fixture.clear().await;
                sqlx::query("DELETE FROM documents WHERE dataset_id = $1")
                    .bind(other.id)
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                fixture.insert(&docs).await;
                fixture.insert_into(other.id, &other_docs).await;
            });
            let perspective: Perspective = perspective.parse().unwrap();
            for (dataset, docs) in [(&fixture.dataset, &docs), (&other, &other_docs)] {
                let expected = oracle(docs, &perspective, &access, &request);
                let source = open_blocking(&split, dataset, &perspective, access.clone());
                prop_assert_eq!(complete(&source, &request), expected, "{:?}", request);
                let scan = source.take_explain().pop().expect("one scan");
                let ascending = request.order[0].direction == Direction::Asc;
                prop_assert_eq!(scan.sql.contains("UNION ALL"), ascending, "{}", scan.sql);
                prop_assert!(scan.fallback.is_none(), "{:?}", scan.fallback);
            }
            Ok(())
        },
    )
    .await;
}
