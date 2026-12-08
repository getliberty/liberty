//! The GROQ queries the Studio sends in the E1 (read-only) Studio e2e
//! group, recorded from the intercept proxy's access log of a run
//! (`cargo xtask verify --stage e2e --suite studio-e2e --cases-from <the
//! 22 E1 ids>`; `target/verify/artifacts/studio-e2e/proxy.log`, every
//! distinct `query`, `perspective` and `$param` of `GET …/data/query/…`;
//! the run sent no query by POST). 2026-12-04, M1 R7.
//!
//! What is asserted is pushdown only, never results (the suites and the
//! differential tests own behaviour): each query's scans, in order, have
//! the recorded [`Coverage`] and no fallback. A planner change that pushes
//! less fails here; one that pushes more updates the table. When the Studio
//! pin moves, record the log again and replace [`LOG`].
//!
//! Every query also evaluates without error over the documents below, so
//! each scan has rows to read (the run's dataset was empty). The document
//! list's filter calls `text::query`: with the empty search Studio sends
//! (`"*"`) it matches everything, so its filter pushes exactly.

use liberty_core::Perspective;
use liberty_groq::{DateTime, EvalContext, Params, evaluate, parse};
use liberty_store::{Coverage, ReadAccess};
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::query::dataset::{Fixture, open_blocking, with_system};

/// One recorded query and the coverage of each scan it makes.
struct Logged {
    query: &'static str,
    perspective: Perspective,
    /// The `$param`s as one JSON object.
    params: &'static str,
    scans: &'static [Coverage],
}

/// The log: one entry per distinct query, perspective and parameters, in
/// the order the run first sent them.
const LOG: &[Logged] = &[
    Logged {
        query: r#"*[_type=="system.variant" && _id in path("_.variants.*")] {
  _id,
  _type,
  _rev,
  _createdAt,
  _updatedAt,
  name,
  conditions,
  "priority": coalesce(priority, 0),
  metadata,
} | order(_createdAt desc)"#,
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r"{}",
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[],
    },
    Logged {
        query: r#"*[_type=="system.release" && _id in path("_.releases.*")] {
  _id,
  _type,
  _rev,
  _createdAt,
  _updatedAt,
  state,
  finalDocumentStates,
  publishAt,
  publishedAt,
  "metadata": coalesce(metadata, {
    "title": "",
    "releaseType": "undecided",
  }),
  // Content Lake initially encoded non-error states as {error: {message: ""}}. This projection
  // ensures the error field only appears if the document has a non-empty error message.
  ...select(
    length(error.message) > 0 => { error },
    {}
  ),
} | order(_createdAt desc)"#,
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"*[_type == "author"][0...20]{_id}"#,
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[Coverage::Exact],
    },
    Logged {
        query: r#"*[_type == "author"][0...8]{_id}"#,
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[Coverage::Exact],
    },
    Logged {
        query: r"1",
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[],
    },
    Logged {
        query: r"*[0]._id",
        perspective: Perspective::Raw,
        params: r"{}",
        scans: &[Coverage::Exact],
    },
    Logged {
        query: r#"[*[sanity::versionOf("singletonSettings")]._id,*[sanity::versionOf("currentlyReading")]._id,*[sanity::versionOf("validation")]._id]"#,
        perspective: Perspective::Raw,
        params: r"{}",
        // `sanity::versionOf` has no constraint: a residual filter.
        scans: &[Coverage::Ordered, Coverage::Ordered, Coverage::Ordered],
    },
    Logged {
        query: r#"{"0": count(*[_type == $c0_type]),"1": count(*[_type == $c1_type])}"#,
        perspective: Perspective::Drafts,
        params: r#"{"c0_type": "book", "c1_type": "species"}"#,
        scans: &[Coverage::FilteredOrdered, Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"// findability-mvi:5
// findability-source: list
*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id, _originalId, "orderings": [_updatedAt]} | order(orderings[0] desc) [0...$__limit]"#,
        perspective: Perspective::Drafts,
        params: r#"{"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["manyViews"], "type": "manyViews"}"#,
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"// findability-mvi:5
// findability-source: list
*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id, _originalId, "orderings": [_updatedAt]} | order(orderings[0] desc) [0...$__limit]"#,
        perspective: Perspective::Drafts,
        params: r#"{"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["author"], "type": "author"}"#,
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"// findability-mvi:5
// findability-source: list
*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id, _originalId, "orderings": [name]} | order(lower(orderings[0]) asc) [0...$__limit]"#,
        perspective: Perspective::Drafts,
        params: r#"{"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["author"], "type": "author"}"#,
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"// findability-mvi:5
// findability-source: list
*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id, _originalId, "orderings": [_updatedAt]} | order(orderings[0] desc) [0...$__limit]"#,
        perspective: Perspective::Drafts,
        params: r#"{"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["book"], "type": "book"}"#,
        scans: &[Coverage::FilteredOrdered],
    },
    Logged {
        query: r#"// findability-mvi:5
// findability-source: list
*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id, _originalId, "orderings": [title, publicationYear]} | order(lower(orderings[0]) asc,orderings[1] asc) [0...$__limit]"#,
        perspective: Perspective::Drafts,
        params: r#"{"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["book"], "type": "book"}"#,
        scans: &[Coverage::FilteredOrdered],
    },
];

/// A few documents of the types the queries name, published and draft,
/// and a release: enough that every scan has rows to read.
fn documents() -> Vec<Json> {
    [
        ("a1", json!({"_type": "author", "name": "Ada"})),
        ("a2", json!({"_type": "author", "name": "Bo"})),
        ("drafts.a2", json!({"_type": "author", "name": "Bo 2"})),
        (
            "b1",
            json!({"_type": "book", "title": "T", "publicationYear": 2001}),
        ),
        ("drafts.b2", json!({"_type": "book", "title": "U"})),
        ("s1", json!({"_type": "species"})),
        ("m1", json!({"_type": "manyViews"})),
        ("singletonSettings", json!({"_type": "settings"})),
        (
            "_.releases.r1",
            json!({"_type": "system.release", "state": "active", "metadata": {"title": "R"}}),
        ),
    ]
    .into_iter()
    .map(|(id, doc)| with_system(id, doc))
    .collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn studio_e1_queries_push_as_recorded(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    fixture.insert(&documents()).await;
    let (store, dataset) = (fixture.on.clone(), fixture.dataset.clone());
    tokio::task::spawn_blocking(move || {
        let mut observed = Vec::new();
        for logged in LOG {
            let source = open_blocking(&store, &dataset, &logged.perspective, ReadAccess::All);
            let params: Params = serde_json::from_str(logged.params).unwrap();
            let mut cx = EvalContext::new(DateTime::EPOCH);
            cx.params = params;
            let query = parse(logged.query).unwrap();
            if let Err(error) = evaluate(&query, &source, &cx) {
                panic!("{}: {error}", logged.query);
            }
            let explain = source.take_explain();
            for scan in &explain {
                assert_eq!(scan.fallback, None, "{}\n{}", logged.query, scan.sql);
            }
            let coverage: Vec<Coverage> = explain.iter().map(|scan| scan.coverage).collect();
            observed.push((logged.query, coverage));
        }
        for ((query, coverage), logged) in observed.iter().zip(LOG) {
            assert_eq!(coverage.as_slice(), logged.scans, "{query}");
        }
        assert_eq!(observed.len(), LOG.len());
    })
    .await
    .unwrap();
}
