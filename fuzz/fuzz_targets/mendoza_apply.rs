//! Decoding and applying any mendoza patch to any document never panics;
//! the wire format round-trips; and whatever a patch builds, the encoder
//! can patch back to.
//!
//! Input: one JSON object `{"left": <document>, "patch": <wire array>}`
//! (the shape of the lines of `mendoza-js-apply.jsonl`). Oracles:
//!
//! - `from_value(to_value(p)) == p` for every decoded patch;
//! - a successful apply nests within `MAX_DEPTH` (the crate invariant), so
//!   `create_patch(left, right)` succeeds and applies back to `right`.
//!
//! Run: `cargo xtask fuzz seed`, then `cargo fuzz run mendoza_apply -- -timeout=5`
//! (seeds: the mendoza-js and Go fixtures of `liberty-mendoza`).
#![no_main]

use liberty_mendoza::{Patch, apply_patch, create_patch};
use liberty_value::Value;

libfuzzer_sys::fuzz_target!(|json: &[u8]| {
    let Ok(input) = Value::from_slice(json) else {
        return;
    };
    let (Some(left), Some(wire)) = (input.get("left"), input.get("patch")) else {
        return;
    };
    let Ok(patch) = Patch::from_value(wire) else {
        return;
    };
    let reencoded = Patch::from_value(&patch.to_value());
    assert_eq!(reencoded.as_ref(), Ok(&patch), "{}", wire.to_json_string());
    let Ok(right) = apply_patch(left, &patch) else {
        return;
    };
    let back = create_patch(left, &right)
        .unwrap_or_else(|error| panic!("an applied result is diffable: {error}"));
    let rebuilt =
        apply_patch(left, &back).unwrap_or_else(|error| panic!("a created patch applies: {error}"));
    assert!(
        rebuilt.same_as(&right),
        "{} != {}",
        rebuilt.to_json_string(),
        right.to_json_string()
    );
});
