//! Parsing any bytes as a JSON document never panics (no stack overflow
//! past `MAX_DEPTH`), and what parses prints as `JSON.stringify` would and
//! re-parses to an equal value that prints the same bytes.
//!
//! Run: `cargo xtask fuzz seed`, then `cargo fuzz run value_json -- -timeout=5`
//! (seeds: the request bodies of the other targets' seeds).
#![no_main]

use liberty_value::Value;

libfuzzer_sys::fuzz_target!(|json: &[u8]| {
    let Ok(value) = Value::from_slice(json) else {
        return;
    };
    let printed = value.to_json_string();
    let reparsed = Value::from_slice(printed.as_bytes())
        .unwrap_or_else(|error| panic!("{printed} does not parse back: {error}"));
    assert!(reparsed.same_as(&value), "{printed}");
    assert_eq!(reparsed.to_json_string(), printed);
});
