//! Oracle fixture, projection, dereference, `order()` and `score()` mapping tests.

use std::collections::BTreeMap;

use serde_json::json;

use super::{ORACLE_QUERY, eval, mapping, oracle_doc};
use crate::source_map::{SourceMap, SourceMapDocument, SourceMapMode, SourceMapSource};

/// Oracle `result-source-map`: `withKeyArraySelector` exact documents, paths and mappings.
#[test]
fn oracle_result_source_map_with_key_array_selector() {
    let (result, map) = eval(
        &[oracle_doc()],
        ORACLE_QUERY,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(
        result,
        json!({
            "title": "T",
            "texts": ["a", "b"],
            "second": "b",
            "tags": ["x", "y"],
            "name": "N"
        })
    );
    assert_eq!(
        map,
        SourceMap {
            documents: vec![SourceMapDocument {
                id: "s1".into(),
                doc_type: "post".into(),
            }],
            paths: vec![
                "$['author']['name']".into(),
                "$['body'][?(@._key=='k1')]['text']".into(),
                "$['body'][?(@._key=='k2')]['text']".into(),
                "$['tags']".into(),
                "$['title']".into(),
            ],
            mappings: BTreeMap::from([
                ("$['name']".into(), mapping(0, 0)),
                ("$['second']".into(), mapping(0, 2)),
                ("$['tags']".into(), mapping(0, 3)),
                ("$['texts'][0]".into(), mapping(0, 1)),
                ("$['texts'][1]".into(), mapping(0, 2)),
                ("$['title']".into(), mapping(0, 4)),
            ]),
        }
    );
}

/// Oracle `result-source-map`: `resultSourceMap=true` uses numeric array indices.
#[test]
fn oracle_result_source_map_index_mode() {
    let (_, map) = eval(&[oracle_doc()], ORACLE_QUERY, &[], SourceMapMode::Index);
    assert_eq!(
        map.paths,
        vec![
            "$['author']['name']",
            "$['body'][0]['text']",
            "$['body'][1]['text']",
            "$['tags']",
            "$['title']",
        ]
    );
    assert_eq!(map.mappings["$['texts'][0]"], mapping(0, 1));
    assert_eq!(map.mappings["$['texts'][1]"], mapping(0, 2));
    assert_eq!(map.mappings["$['second']"], mapping(0, 2));
}

/// Whole document query (`*[_id == $id][0]`): root `$` maps to source `$`.
#[test]
fn whole_document_query_maps_root_to_document() {
    let doc = json!({
        "_id": "doc-1",
        "_type": "smoke",
        "items": [{"_key": "a", "label": "first"}]
    });
    let (_, map) = eval(
        &[doc],
        "*[_id == $id][0]",
        &[("id", json!("doc-1"))],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(
        map,
        SourceMap {
            documents: vec![SourceMapDocument {
                id: "doc-1".into(),
                doc_type: "smoke".into(),
            }],
            paths: vec!["$".into()],
            mappings: BTreeMap::from([("$".into(), mapping(0, 0))]),
        }
    );
}

/// Projection query (`*[_id == $id][0]{label}`): maps `$['label']` -> `$['label']`.
#[test]
fn simple_projection_maps_projected_field() {
    let doc = json!({"_id": "stega-1", "_type": "smoke", "label": "stega smoke test"});
    let (result, map) = eval(
        &[doc],
        "*[_id == $id][0]{label}",
        &[("id", json!("stega-1"))],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(result, json!({"label": "stega smoke test"}));
    assert_eq!(
        map,
        SourceMap {
            documents: vec![SourceMapDocument {
                id: "stega-1".into(),
                doc_type: "smoke".into(),
            }],
            paths: vec!["$['label']".into()],
            mappings: BTreeMap::from([("$['label']".into(), mapping(0, 0))]),
        }
    );
}

/// References (`->`), splats (`...`), `coalesce()`, `select()`, `order()`,
/// and `_originalId` (drafts perspective overlay) preserve exact provenance.
#[test]
fn deref_splat_coalesce_order_and_original_id() {
    let docs = vec![
        json!({
            "_id": "p1",
            "_originalId": "drafts.p1",
            "_type": "post",
            "title": "Hello",
            "author": {"_ref": "a1"},
            "items": [
                {"_key": "k2", "n": 2, "label": "second"},
                {"_key": "k1", "n": 1, "label": "first"}
            ]
        }),
        json!({"_id": "a1", "_type": "author", "name": "Ada"}),
    ];
    let query = r#"*[_id == "p1"][0]{
        ...,
        "authorName": author->name,
        "heading": coalesce(missing, title),
        "ordered": (items | order(n asc))[].label,
        "computed": 1 + 2
    }"#;
    let (_, map) = eval(&docs, query, &[], SourceMapMode::WithKeyArraySelector);
    assert!(map.documents.contains(&SourceMapDocument {
        id: "drafts.p1".into(),
        doc_type: "post".into(),
    }));
    assert!(map.documents.contains(&SourceMapDocument {
        id: "a1".into(),
        doc_type: "author".into(),
    }));
    let lookup = |result_path: &str| {
        let m = map
            .mappings
            .get(result_path)
            .unwrap_or_else(|| panic!("missing mapping for {result_path}; map = {map:#?}"));
        let SourceMapSource::DocumentValue { document, path } = m.source;
        (
            map.documents[document].id.as_str(),
            map.paths[path].as_str(),
        )
    };
    assert_eq!(lookup("$['title']"), ("drafts.p1", "$['title']"));
    assert_eq!(lookup("$['authorName']"), ("a1", "$['name']"));
    assert_eq!(lookup("$['heading']"), ("drafts.p1", "$['title']"));
    assert_eq!(
        lookup("$['ordered'][0]"),
        ("drafts.p1", "$['items'][?(@._key=='k1')]['label']")
    );
    assert_eq!(
        lookup("$['ordered'][1]"),
        ("drafts.p1", "$['items'][?(@._key=='k2')]['label']")
    );
    assert!(!map.mappings.contains_key("$['computed']"));
}

/// Unreferenced documents and empty/literal queries emit clean minimal maps.
#[test]
fn empty_and_literal_queries_omit_unused_documents() {
    let (_, empty_map) = eval(
        &[oracle_doc()],
        "*[_id == 'missing'][0]",
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(empty_map, SourceMap::default());

    let (_, lit_map) = eval(&[oracle_doc()], "1 + 1", &[], SourceMapMode::Index);
    assert_eq!(lit_map, SourceMap::default());
}

/// `score()` preserves item provenance and never maps synthetic `_score`.
#[test]
fn score_preserves_provenance_and_omits_synthetic_score_field() {
    let docs = vec![
        json!({"_id": "p1", "_type": "post", "title": "alpha beta"}),
        json!({"_id": "p2", "_type": "post", "title": "gamma"}),
        oracle_doc(),
    ];

    let (res, map) = eval(
        &docs,
        r#"(*[_type == "post"] | score(title match "alpha"))[0]{title, _score}"#,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    assert_eq!(res["title"], json!("alpha beta"));
    assert!(res["_score"].as_f64().is_some_and(|s| s > 0.0));
    assert!(map.mappings.contains_key("$['title']"), "{map:#?}");
    assert!(!map.mappings.contains_key("$['_score']"), "{map:#?}");

    let (_, whole_map) = eval(
        &docs,
        r#"(*[_type == "post"] | score(title match "alpha"))[0]"#,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    assert!(
        whole_map.mappings.contains_key("$['title']"),
        "{whole_map:#?}"
    );
    assert!(
        !whole_map.mappings.contains_key("$['_score']"),
        "{whole_map:#?}"
    );

    let (_, proj_map) = eval(
        &docs,
        r#"([...*[_type == "post"]{_id, _type, "heading": title}] | score(heading match "alpha"))[0]"#,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    let m = proj_map
        .mappings
        .get("$['heading']")
        .unwrap_or_else(|| panic!("missing heading mapping: {proj_map:#?}"));
    let SourceMapSource::DocumentValue { document, path } = m.source;
    assert_eq!(proj_map.documents[document].id, "p1");
    assert_eq!(proj_map.paths[path], "$['title']");
    assert!(
        !proj_map.mappings.contains_key("$['_score']"),
        "{proj_map:#?}"
    );

    let (_, nested_map) = eval(
        &docs,
        r#"*[_id == "s1"][0]{"scored": body | score(text match "b")}"#,
        &[],
        SourceMapMode::WithKeyArraySelector,
    );
    let m = nested_map
        .mappings
        .get("$['scored'][0]['text']")
        .unwrap_or_else(|| panic!("missing nested scored mapping: {nested_map:#?}"));
    let SourceMapSource::DocumentValue { document, path } = m.source;
    assert_eq!(nested_map.documents[document].id, "s1");
    assert_eq!(nested_map.paths[path], "$['body'][?(@._key=='k2')]['text']");
    assert!(
        !nested_map.mappings.contains_key("$['scored'][0]['_score']"),
        "{nested_map:#?}"
    );
}
