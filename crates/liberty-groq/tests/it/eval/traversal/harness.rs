//! Fixtures for the traversal tests; runs go through `crate::harness`.

use liberty_groq::{Error, MemorySource, ValidationKind};
use serde_json::{Value as Json, json};

use crate::harness::{Run, source};

pub(super) fn eval_params(query: &str, params: Json) -> Result<Json, Error> {
    Run::default()
        .params(params)
        .json(query, &MemorySource::default())
}

pub(super) fn library() -> MemorySource {
    source(json!([
        {"_id": "a1", "_type": "author", "name": "Ann"},
        {"_id": "a2", "_type": "author", "name": "Bob"},
        {"_id": "b1", "_type": "book", "title": "One", "author": {"_ref": "a1"},
         "k": 2, "tags": [{"v": [1, 2]}, {"v": [2, 3]}]},
        {"_id": "b2", "_type": "book", "title": "Two", "author": {"_ref": "a1"},
         "lost": {"_ref": "zz", "_weak": true}, "plain": {"x": 1}},
        {"_id": "b3", "_type": "book", "title": "Three", "author": {"_ref": "a2"}},
    ]))
}

pub(super) fn validation_kind(result: Result<Json, Error>) -> ValidationKind {
    match result {
        Err(Error::Validation { kind, .. }) => kind,
        other => panic!("expected a validation error, got {other:?}"),
    }
}
