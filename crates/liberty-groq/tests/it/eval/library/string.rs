//! `string::` functions.

use serde_json::json;

use crate::harness::check;

#[test]
fn lower_and_upper_map_full_unicode() {
    check(&[
        ("lower('ÀBC')", json!("àbc")),
        ("string::lower('ΑΣ')", json!("ας")),
        ("upper('straße')", json!("STRASSE")),
        ("string::upper('abc')", json!("ABC")),
        ("lower(1)", json!(null)),
        ("upper(null)", json!(null)),
        ("string::lower(['A'])", json!(null)),
        ("string::upper({})", json!(null)),
        ("lower(true)", json!(null)),
    ]);
}

#[test]
fn string_split() {
    check(&[
        ("string::split('', ',')", json!([])),
        ("string::split('', '')", json!([])),
        ("string::split(',', ',')", json!(["", ""])),
        (
            "string::split(',a,b,c,', ',')",
            json!(["", "a", "b", "c", ""]),
        ),
        ("string::split('añ😀', '')", json!(["a", "ñ", "😀"])),
        ("string::split('a', 42)", json!(null)),
        ("string::split('a', null)", json!(null)),
        ("string::split('a', ['a'])", json!(null)),
        ("string::split('a', {})", json!(null)),
        ("string::split(1, ',')", json!(null)),
    ]);
}

#[test]
fn string_starts_with() {
    check(&[
        ("string::startsWith('foobar', 'foo')", json!(true)),
        ("string::startsWith('foobar', '')", json!(true)),
        ("string::startsWith('foo', 'bar')", json!(false)),
        ("string::startsWith('foo', 1)", json!(null)),
        ("string::startsWith(1, 'foo')", json!(null)),
        ("string::startsWith(null, null)", json!(null)),
    ]);
}
