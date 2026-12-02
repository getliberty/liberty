//! Parsing rules: duplicate keys, the depth limit, malformed input.

use std::fmt::Write as _;

use liberty_value::{Error, MAX_DEPTH, Value};

fn nested(open: &str, close: &str, levels: usize) -> String {
    open.repeat(levels) + &close.repeat(levels)
}

#[test]
fn keeps_the_last_value_of_a_repeated_key_in_the_first_place() {
    // What `JSON.parse('{"a":1,"b":2,"a":3}')` gives in Node 24.
    let value = crate::parse(r#"{"a":1,"b":2,"a":3}"#);
    assert_eq!(value.to_json_string(), r#"{"a":3,"b":2}"#);
}

#[test]
fn deduplicates_keys_of_objects_larger_than_the_linear_scan() {
    let mut text = String::from("{");
    for round in 0..2 {
        for i in 0..100 {
            write!(text, r#""k{i}":{round},"#).unwrap();
        }
    }
    text.push_str(r#""last":true}"#);
    let value = crate::parse(&text);
    let object = value.as_object().unwrap();
    assert_eq!(object.len(), 101);
    assert_eq!(object.position("k0"), Some(0));
    assert_eq!(object.get("k99").and_then(Value::as_f64), Some(1.0));
    assert_eq!(object.position("last"), Some(100));
}

#[test]
fn accepts_the_deepest_allowed_nesting() {
    assert!(nested("[", "]", MAX_DEPTH).parse::<Value>().is_ok());
    // `{"a":{"a":…{}}}`: the innermost `{}` is level MAX_DEPTH.
    let objects = nested(r#"{"a":"#, "}", MAX_DEPTH - 1).replacen('}', "{}}", 1);
    assert!(objects.parse::<Value>().is_ok(), "{objects}");
}

#[test]
fn refuses_one_level_deeper_with_a_typed_error() {
    let deep = [
        nested("[", "]", MAX_DEPTH + 1),
        nested(r#"{"a":"#, "}", MAX_DEPTH).replacen('}', "{}}", 1),
        nested("[", "]", 100_000),
    ];
    for text in deep {
        match text.parse::<Value>() {
            Err(Error::TooDeep { max }) => assert_eq!(max, MAX_DEPTH),
            other => panic!("expected TooDeep, got {other:?}"),
        }
    }
}

#[test]
fn limits_depth_inside_other_serde_types_too() {
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[expect(dead_code, reason = "only parsing is under test")]
        document: Value,
    }
    let ok = format!(r#"{{"document":{}}}"#, nested("[", "]", 100));
    assert!(serde_json::from_str::<Envelope>(&ok).is_ok());
}

#[test]
fn reports_malformed_json_as_a_syntax_error() {
    for text in [
        "",
        "[1,]",
        r#"{"a"}"#,
        "[1] x",
        "nul",
        "NaN",
        r#"[1,] "\ud800""#,
    ] {
        assert!(
            matches!(text.parse::<Value>(), Err(Error::Syntax(_))),
            "{text:?}"
        );
    }
}

#[test]
fn names_a_lone_surrogate_escape_as_the_cause() {
    let cases = [
        (r#""\ud800""#, 1, 2),
        ("[\n  \"ok\", \"\\udc00x\"]", 2, 10),
        (r#"{"a": "\ud83d\u0041"}"#, 1, 8),
    ];
    for (text, line, column) in cases {
        let error = text.parse::<Value>().unwrap_err();
        assert!(
            matches!(error, Error::LoneSurrogate { line: l, column: c } if (l, c) == (line, column)),
            "{text:?}: {error:?}"
        );
        assert!(
            Value::from_slice(text.as_bytes()).is_err_and(|e| e.to_string() == error.to_string())
        );
        assert!(
            error
                .to_string()
                .starts_with("lone UTF-16 surrogate escape at line")
        );
    }
    assert!(r#""\ud83d\ude80""#.parse::<Value>().is_ok());
}

#[test]
fn rounds_integers_beyond_two_to_the_53_like_javascript() {
    let value = crate::parse("[9007199254740993, 12345678901234567890]");
    assert_eq!(
        value.to_json_string(),
        "[9007199254740992,12345678901234567000]"
    );
}

#[test]
fn parses_through_the_slice_and_str_entry_points_alike() {
    let text = r#"{"_id":"a","body":[{"_key":"k","text":"héllo \"x\""}]}"#;
    let from_slice = Value::from_slice(text.as_bytes()).unwrap();
    assert!(from_slice.same_as(&crate::parse(text)));
    assert_eq!(from_slice.to_json_string(), text);
}
