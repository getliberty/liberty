//! The bench workloads (`tests/fixtures/bench/workloads.json`, which
//! `tests/fixtures/bench/mutator.mjs` runs on `@sanity/mutator`), loaded
//! once and checked to do what they claim before anything is measured.

use liberty_mutate::{CompiledPatch, Patch, Semantics, apply};
use liberty_value::Value;
use serde::Deserialize;

/// One workload: a document and the patch applied to it.
pub(crate) struct Workload {
    /// The key in `workloads.json`.
    pub(crate) name: &'static str,
    /// The bench label (as `mutator.mjs` prints it).
    pub(crate) label: &'static str,
    /// The document as JSON text, to parse fresh (owned alone) copies.
    pub(crate) text: String,
    /// The document, parsed once.
    pub(crate) doc: Value,
    /// The patch as JSON, deserialized per run where JS does that too.
    pub(crate) raw_patch: serde_json::Value,
    pub(crate) compiled: CompiledPatch,
}

const WORKLOADS: [(&str, &str); 4] = [
    ("small", "small_set_unset"),
    ("keyed", "insert_keyed_1k"),
    ("dmp", "dmp_10kb"),
    ("many", "many_ops"),
];

/// `workloads.json`.
pub(crate) fn file() -> serde_json::Value {
    let text = include_str!("../../tests/fixtures/bench/workloads.json");
    serde_json::from_str(text).unwrap_or_else(|e| panic!("workloads.json: {e}"))
}

/// Every workload, each checked against its claim.
pub(crate) fn all() -> Vec<Workload> {
    let all = file();
    WORKLOADS
        .iter()
        .map(|&(name, label)| {
            let text = all[name]["doc"].to_string();
            let doc: Value = text.parse().unwrap_or_else(|e| panic!("{name}: {e}"));
            let raw_patch = all[name]["patch"].clone();
            let patch = Patch::deserialize(&raw_patch).unwrap_or_else(|e| panic!("{name}: {e}"));
            let compiled = patch.compile().unwrap_or_else(|e| panic!("{name}: {e}"));
            let workload = Workload {
                name,
                label,
                text,
                doc,
                raw_patch,
                compiled,
            };
            workload.check(&all[name]);
            workload
        })
        .collect()
}

impl Workload {
    /// A fresh copy of the document that nothing else shares.
    pub(crate) fn owned_doc(&self) -> Value {
        self.text
            .parse()
            .unwrap_or_else(|e| panic!("{}: {e}", self.name))
    }

    /// Asserts the workload does what it claims (as `mutator.mjs` does),
    /// and that applying to a clone leaves the original as it was.
    fn check(&self, raw: &serde_json::Value) {
        let before = self.doc.to_json_string();
        let patched = apply(self.doc.clone(), &self.compiled, Semantics::MutatorJs)
            .unwrap_or_else(|e| panic!("{}: {e}", self.name));
        assert_eq!(
            self.doc.to_json_string(),
            before,
            "{}: original changed",
            self.name
        );
        let owned = apply(self.owned_doc(), &self.compiled, Semantics::MutatorJs)
            .unwrap_or_else(|e| panic!("{}: {e}", self.name));
        assert!(
            patched.same_as(&owned),
            "{}: kept and owned differ",
            self.name
        );
        if let Some(expected) = raw.get("expected") {
            let body = serde_json::Value::from(patched.get("body").unwrap_or(&Value::Null));
            assert_eq!(&body, expected, "{} does not do what it claims", self.name);
        }
        if self.name == "keyed" {
            let items = patched.get("items").and_then(Value::as_array);
            let key = items
                .and_then(|items| items.get(501))
                .and_then(|item| item.get("_key"))
                .and_then(Value::as_str);
            assert_eq!(items.map(liberty_value::Array::len), Some(1001));
            assert_eq!(key, Some("new"), "keyed does not do what it claims");
        }
    }
}
