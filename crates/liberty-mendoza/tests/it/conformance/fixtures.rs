//! Loading the vendored upstream fixtures (see `tests/fixtures/README.md`).

use serde::Deserialize;
use serde_json::Value;

/// A document pair with the patches the Go reference encoder emitted.
#[derive(Deserialize)]
pub(crate) struct GoCase {
    pub(crate) origin: String,
    pub(crate) left: Value,
    pub(crate) right: Value,
    pub(crate) patch: Value,
    pub(crate) reverse: Value,
}

/// One `applyPatch` call recorded from the mendoza-js test suite.
#[derive(Deserialize)]
pub(crate) struct JsCase {
    pub(crate) source: String,
    pub(crate) left: Value,
    pub(crate) patch: Value,
    pub(crate) right: Option<Value>,
    pub(crate) error: Option<String>,
}

pub(crate) fn go_cases() -> Vec<GoCase> {
    let text = include_str!("../../fixtures/go-patches.json");
    serde_json::from_str(text).expect("go-patches.json parses")
}

pub(crate) fn js_cases() -> Vec<JsCase> {
    include_str!("../../fixtures/mendoza-js-apply.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).expect("fixture line parses"))
        .collect()
}
