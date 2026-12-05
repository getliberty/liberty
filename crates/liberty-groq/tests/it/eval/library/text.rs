//! `text::query()` on the right of `match`, through the public API (Sanity's
//! GROQ function reference, "`text::query()`").

use liberty_groq::{Error, LimitExceeded, MemorySource};
use serde_json::{Value as Json, json};

use crate::harness::{Run, source};

fn books() -> MemorySource {
    source(json!([
        {"_id": "b1", "_type": "book", "title": "Dracula",
         "details": {"blurb": "Vampires in London", "keywords": ["gothic", "horror"]}},
        {"_id": "b2", "_type": "book", "title": "Frankenstein",
         "details": {"blurb": "A creature in Geneva"}},
        {"_id": "drafts.b3", "_type": "book", "title": "Google Pixel 9 Pro"},
        {"_id": "p1", "_type": "phone"},
    ]))
}

fn run(query: &str, params: Json) -> Json {
    Run::default().params(params).eval(query, &books())
}

#[test]
fn filters_by_words_phrases_wildcards_and_negation() {
    for (text, expected) in [
        ("dracula", json!(["b1"])),
        ("vampires london", json!(["b1"])),
        ("fRaNk*", json!(["b2"])),
        ("*stein", json!(["b2"])),
        ("in -geneva", json!(["b1"])),
        ("gothic", json!(["b1"])),
        ("\"google pixel\"", json!(["drafts.b3"])),
        ("\"pixel google\"", json!([])),
        ("google -pro", json!([])),
    ] {
        let query = "*[_type == 'book' && @ match text::query($q)]._id";
        assert_eq!(run(query, json!({"q": text})), expected, "{text}");
    }
}

#[test]
fn empty_and_wildcard_queries_match_every_document() {
    for text in ["", "*"] {
        let query = "*[missing match text::query($q)]._id";
        assert_eq!(
            run(query, json!({"q": text})),
            json!(["b1", "b2", "drafts.b3", "p1"]),
            "{text:?}"
        );
    }
}

#[test]
fn system_attributes_are_searched_only_when_named() {
    assert_eq!(
        run("*[@ match text::query('b1')]._id", json!({})),
        json!([])
    );
    assert_eq!(
        run("*[[@, _id] match text::query('b1')]._id", json!({})),
        json!(["b1"])
    );
}

#[test]
fn a_non_string_query_never_matches() {
    assert_eq!(run("*[@ match text::query(1)]._id", json!({})), json!([]));
    assert_eq!(
        run("*[@ match text::query(null)]._id", json!({})),
        json!([])
    );
}

#[test]
fn score_ranks_by_occurrences_of_any_clause() {
    let query = "*[_type == 'book'] | score(@ match text::query('in london')) \
                 | order(_score desc) [_score > 0] {_id}";
    assert_eq!(run(query, json!({})), json!([{"_id": "b1"}, {"_id": "b2"}]));
}

#[test]
fn text_query_outside_match_stays_unsupported() {
    let result = Run::default().value("text::query('x') == 1", &books());
    assert!(
        matches!(&result, Err(Error::Unsupported { function, .. }) if function == "text::query"),
        "{result:?}"
    );
}

#[test]
fn studio_document_list_filter_evaluates() {
    let query = r#"*[_type in $__types && ([@, _id] match text::query($__query) || _id in string::split($__rawQuery, "/") || references($__rawQuery)) && (_type == $type)] {_type, _id} | order(_id desc) [0...$__limit]"#;
    let params = json!({"__limit": 101, "__query": "*", "__rawQuery": "", "__types": ["book"], "type": "book"});
    assert_eq!(
        run(query, params),
        json!([
            {"_type": "book", "_id": "drafts.b3"},
            {"_type": "book", "_id": "b2"},
            {"_type": "book", "_id": "b1"},
        ])
    );
}

#[test]
fn walking_a_large_subject_without_text_is_charged() {
    let big: Vec<Json> = (0..100_000)
        .map(|n| json!({"_key": n, "n": n, "flags": [true, null]}))
        .collect();
    let mut setup = Run::default().param("big", Json::Array(big));
    setup.cx.limits.max_steps = 2_000;
    let result = setup.value("$big match text::query('x')", &MemorySource::default());
    assert!(
        matches!(&result, Err(Error::Limit(LimitExceeded::Steps { .. }))),
        "{result:?}"
    );
}
