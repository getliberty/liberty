//! Decoder behaviour where Go and JS differ, and where this port is stricter
//! than both (it errors instead of producing `undefined` or panicking).

use liberty_mendoza::{Error, Patch};
use serde_json::{Value, json};

fn apply(left: &Value, wire: &Value) -> Result<Value, Error> {
    crate::documents::apply(left, &Patch::from_json(wire)?)
}

#[test]
fn blank_with_an_empty_string_slice_is_an_empty_string_like_js() {
    // Go yields null here; mendoza-js (Studio) yields "".
    assert_eq!(apply(&json!("abc"), &json!([2, 23, 1, 1])), Ok(json!("")));
}

#[test]
fn blank_with_an_empty_array_slice_is_an_empty_array_like_js() {
    // Go yields null here; mendoza-js (Studio) yields [].
    assert_eq!(apply(&json!([1, 2]), &json!([2, 21, 1, 1])), Ok(json!([])));
}

#[test]
fn set_field_keeps_the_position_of_an_existing_key() {
    let result = apply(&json!({"a": 1, "b": 2}), &json!([17, 9, "a"])).expect("applies");
    let keys: Vec<&str> = result
        .as_object()
        .map_or_else(Vec::new, |m| m.keys().map(String::as_str).collect());
    assert_eq!(keys, ["a", "b"]);
}

#[test]
fn keys_sort_by_utf16_like_mendoza_js() {
    // UTF-16 order puts U+1F600 (a surrogate pair, 0xD83D…) before U+FFFF;
    // UTF-8 byte order (Go) is the reverse.
    let doc = json!({"\u{FFFF}": 1, "\u{1F600}": 2});
    assert_eq!(apply(&doc, &json!([19, 0])), Ok(json!({"\u{FFFF}": 1})));
    assert_eq!(apply(&doc, &json!([19, 1])), Ok(json!({"\u{1F600}": 2})));
    // ASCII as in the mendoza-js suite: B, _, a, b.
    let ascii = json!({"b": 1, "B": 2, "a": 3, "_": 4});
    assert_eq!(
        apply(&ascii, &json!([19, 0])),
        Ok(json!({"b": 1, "a": 3, "_": 4}))
    );
}

#[test]
fn encoder_indexes_keys_in_utf16_order() {
    let left = json!({"a": 3, "\u{FFFF}": 1, "\u{1F600}": 2});
    let right = json!({"a": 3, "\u{1F600}": 2});
    let patch = crate::documents::diff(&left, &right).expect("shallow documents diff");
    // Sorted: "a", "\u{1F600}", "\u{FFFF}": U+FFFF is field 2.
    assert_eq!(patch.to_json(), json!([19, 2]));
}

#[test]
fn null_output_becomes_any_container() {
    assert_eq!(
        apply(&json!(null), &json!([17, 1, "a"])),
        Ok(json!({"a": 1}))
    );
    assert_eq!(apply(&json!(null), &json!([20, 1])), Ok(json!([1])));
    assert_eq!(apply(&json!(null), &json!([22, "x"])), Ok(json!("x")));
}

#[test]
fn a_string_slice_inside_a_character_widens_to_its_end_like_js() {
    // mendoza-js resolves byte 1 of "é" (2 bytes) to the end of "é"; Go
    // slices the bytes and yields invalid UTF-8.
    assert_eq!(apply(&json!("é"), &json!([2, 23, 0, 1])), Ok(json!("é")));
    assert_eq!(apply(&json!("aéb"), &json!([2, 23, 2, 3])), Ok(json!("")));
    assert_eq!(apply(&json!("aéb"), &json!([2, 23, 2, 4])), Ok(json!("b")));
    assert_eq!(apply(&json!("😀"), &json!([2, 23, 1, 2])), Ok(json!("")));
}

#[test]
fn a_bad_range_on_an_output_of_the_wrong_type_is_out_of_range_like_go() {
    // Go checks input type, then range, then output type; mendoza-js
    // throws a TypeError for the output (or, for strings, coerces it).
    let out_of_range = |left, right, len| Err(Error::SliceOutOfRange { left, right, len });
    assert_eq!(
        apply(&json!([true, false]), &json!([0, 24, 21, 10, 22])),
        out_of_range(10, 22, 2)
    );
    assert_eq!(
        apply(&json!("abc"), &json!([0, 24, 23, 5, 9])),
        out_of_range(5, 9, 3)
    );
    // With the range good, the output type fails.
    assert_eq!(
        apply(&json!([true, false]), &json!([0, 24, 21, 0, 1])),
        Err(Error::OutputType {
            expected: "an array"
        })
    );
    assert_eq!(
        apply(&json!("abc"), &json!([0, 24, 23, 0, 1])),
        Err(Error::OutputType {
            expected: "a string"
        })
    );
}

#[test]
fn stricter_than_upstream() {
    let cases = [
        // JS: pushes `undefined`; Go: error.
        (
            json!([1, 2]),
            json!([7, 5]),
            Error::IndexOutOfRange { index: 5, len: 2 },
        ),
        // JS: deletes the key "undefined".
        (
            json!({"a": 1}),
            json!([19, 3]),
            Error::IndexOutOfRange { index: 3, len: 1 },
        ),
        // JS: stores under the key "undefined"; Go: under "".
        (json!([1]), json!([2, 12, 0, 5]), Error::MissingKey),
        // JS: clamps; Go: error (as for every bad range below).
        (
            json!("abc"),
            json!([2, 23, 2, 9]),
            Error::SliceOutOfRange {
                left: 2,
                right: 9,
                len: 3,
            },
        ),
        (
            json!([1]),
            json!([2, 21, 1, 0]),
            Error::SliceOutOfRange {
                left: 1,
                right: 0,
                len: 1,
            },
        ),
        // Go panics on these.
        (json!({}), json!([3]), Error::EmptyOutputStack),
        (json!({}), json!([9, 9]), Error::EmptyInputStack),
        (json!({}), json!([9, 1]), Error::EmptyInputStack),
        (json!({}), json!([8, 0]), Error::NoSuchParent),
        // Writing to a value of another type.
        (
            json!(1),
            json!([20, 1]),
            Error::OutputType {
                expected: "an array",
            },
        ),
        (
            json!("s"),
            json!([17, 1, "a"]),
            Error::OutputType {
                expected: "an object",
            },
        ),
        (
            json!([]),
            json!([22, "a"]),
            Error::OutputType {
                expected: "a string",
            },
        ),
        (
            json!(null),
            json!([2, 17, 1, "a", 20, 2]),
            Error::OutputType {
                expected: "an array",
            },
        ),
        // Reading from a value of another type.
        (
            json!([1]),
            json!([6, 0]),
            Error::InputType {
                expected: "an object",
            },
        ),
        (
            json!({}),
            json!([7, 0]),
            Error::InputType {
                expected: "an array",
            },
        ),
        (
            json!(1),
            json!([2, 23, 0, 0]),
            Error::InputType {
                expected: "a string",
            },
        ),
    ];
    for (left, wire, expected) in cases {
        assert_eq!(apply(&left, &wire), Err(expected), "{left} {wire}");
    }
}

#[test]
fn applying_does_not_need_the_root_on_the_input_stack_after_a_pop() {
    // Popping the root is allowed; only operations that read input fail.
    assert_eq!(apply(&json!({"a": 1}), &json!([9, 0, 5])), Ok(json!(5)));
}
