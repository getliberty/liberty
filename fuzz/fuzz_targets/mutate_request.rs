//! A `/mutate` body never panics the server's parsers or the patch engine.
//!
//! Input: the request body, read as the wire type (`MutateRequest`). Each
//! `create*` mutation sets the document the following `patch` mutations
//! apply to, in order, under both semantics. Oracles:
//!
//! - the request and every patch print and re-parse to the same text;
//! - every mutator path that parses prints (`toPath`). The printed path is
//!   not checked to parse back: `toPath` is no inverse of the parser in
//!   `@sanity/mutator` either (`a[0:].b` prints as `a[:].b`, a range with
//!   neither bound, which parses as the empty union `a[]`), and the printer
//!   follows it exactly;
//! - a successful apply nests within `MAX_DEPTH` (the crate invariant).
//!
//! Run: `cargo xtask fuzz seed`, then `cargo fuzz run mutate_request -- -timeout=5`
//! (seeds: the `@sanity/mutator` fixtures of `liberty-mutate`, as bodies).
#![no_main]

use liberty_mutate::{Patch, PatchOp, Path, Semantics, apply, check_document_depth};
use liberty_value::Value;
use liberty_wire::MutateRequest;

/// The mutation kinds that carry a whole document.
const CREATES: [&str; 3] = ["create", "createOrReplace", "createIfNotExists"];

libfuzzer_sys::fuzz_target!(|body: &[u8]| {
    let Ok(request) = serde_json::from_slice::<MutateRequest>(body) else {
        return;
    };
    assert_reprints(&request);
    let mut doc = Value::Null;
    for mutation in &request.mutations {
        if let Some(created) = CREATES.iter().find_map(|kind| mutation.get(kind))
            && let Ok(created) = serde_json::from_value(created.clone())
        {
            doc = created;
        }
        let Some(Ok(patch)) = mutation
            .get("patch")
            .map(|patch| serde_json::from_value::<Patch>(patch.clone()))
        else {
            continue;
        };
        assert_reprints(&patch);
        patch
            .ops
            .iter()
            .flat_map(paths)
            .for_each(assert_path_prints);
        let Ok(compiled) = patch.compile() else {
            continue;
        };
        for semantics in [Semantics::MutatorJs, Semantics::ContentLake] {
            if let Ok(patched) = apply(doc.clone(), &compiled, semantics) {
                assert!(check_document_depth(&patched).is_ok(), "{semantics:?}");
                if semantics == Semantics::ContentLake {
                    doc = patched;
                }
            }
        }
    }
});

/// Printing `value` and parsing the text back prints the same text.
fn assert_reprints<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) {
    let printed = serde_json::to_string(value).expect("a parsed value prints");
    let reparsed: T = serde_json::from_str(&printed)
        .unwrap_or_else(|error| panic!("{printed} does not parse back: {error}"));
    let reprinted = serde_json::to_string(&reparsed).expect("a parsed value prints");
    assert_eq!(printed, reprinted);
}

/// The mutator paths an operation names.
fn paths(op: &PatchOp) -> Vec<&str> {
    match op {
        PatchOp::Set(map) | PatchOp::SetIfMissing(map) => {
            map.0.iter().map(|(path, _)| path.as_str()).collect()
        }
        PatchOp::Inc(map) | PatchOp::Dec(map) => {
            map.0.iter().map(|(path, _)| path.as_str()).collect()
        }
        PatchOp::DiffMatchPatch(map) => map.0.iter().map(|(path, _)| path.as_str()).collect(),
        PatchOp::Unset(paths) => paths.iter().map(String::as_str).collect(),
        PatchOp::Insert(insert) => vec![insert.path.as_str()],
    }
}

/// Printing runs to completion; what it prints is `toPath`'s business.
fn assert_path_prints(source: &str) {
    if let Ok(path) = Path::parse(source) {
        drop(path.to_string());
    }
}
