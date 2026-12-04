//! The `string::` namespace (and global `lower`/`upper`), ported from
//! groq-js 03efc92 `src/evaluator/functions/string.ts`. Every argument that is
//! not a string makes the result null.

use super::{Call, Library};
use crate::Error;
use crate::eval::{Evaluator, compared_bytes};
use crate::source::DocumentSource;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StringFunc {
    Lower,
    Upper,
    Split,
    StartsWith,
}

pub(crate) struct StringLib;

impl Library for StringLib {
    type Func = StringFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            StringFunc::Lower => {
                let [text] = call.args()?;
                let text = ev.eval(text, call.scope)?;
                case_mapped(ev, &text, lower)
            }
            StringFunc::Upper => {
                let [text] = call.args()?;
                let text = ev.eval(text, call.scope)?;
                case_mapped(ev, &text, upper)
            }
            StringFunc::Split => {
                let [text, separator] = call.args()?;
                let text = ev.eval(text, call.scope)?;
                let separator = ev.eval(separator, call.scope)?;
                if let (Some(text), Some(separator)) = (text.as_str(), separator.as_str()) {
                    // Counted before anything is built: `O(n)`, no allocation.
                    ev.work(text.len().saturating_add(separator.len()))?;
                    ev.output(part_count(text, separator))?;
                    ev.text(text.len())?;
                }
                Ok(split(&text, &separator))
            }
            StringFunc::StartsWith => {
                let [text, prefix] = call.args()?;
                let text = ev.eval(text, call.scope)?;
                let prefix = ev.eval(prefix, call.scope)?;
                ev.read(compared_bytes(&text, &prefix))?;
                Ok(starts_with(&text, &prefix))
            }
        }
    }
}

/// `map(text)` charged as built text: the input's length before mapping
/// (`O(1)`), and what case mapping added (it may grow text up to threefold,
/// `"ΐ"` → `"Ϊ́"`) once it is known.
fn case_mapped<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    text: &Value,
    map: fn(&Value) -> Value,
) -> Result<Value, Error> {
    let before = text.as_str().map_or(0, str::len);
    ev.work(before)?;
    ev.text(before)?;
    let mapped = map(text);
    ev.text(mapped.as_str().map_or(0, str::len).saturating_sub(before))?;
    Ok(mapped)
}

/// The number of parts [`split`] makes of `text`, without making them.
/// `O(n)`.
fn part_count(text: &str, separator: &str) -> usize {
    match (text.is_empty(), separator.is_empty()) {
        (true, _) => 0,
        (false, true) => text.chars().count(),
        (false, false) => text.matches(separator).count() + 1,
    }
}

/// `lower(s)`: JavaScript `toLowerCase`, the full locale-insensitive Unicode
/// mapping (`SpecialCasing.txt` included). Rust's [`str::to_lowercase`] is the
/// same mapping, including the one context rule, final sigma
/// (`"ΑΣ"` → `"ας"`), which V8 applies too. Checked against Node 24 over
/// every scalar value: the only differences are characters added after
/// Unicode 16 (Node's ICU), which Rust 1.100 (Unicode 18) maps. `O(n)`.
pub(crate) fn lower(text: &Value) -> Value {
    text.as_str()
        .map_or(Value::Null, |s| Value::from(s.to_lowercase()))
}

/// `upper(s)`: JavaScript `toUpperCase` (`"ß"` → `"SS"`). `O(n)`.
pub(crate) fn upper(text: &Value) -> Value {
    text.as_str()
        .map_or(Value::Null, |s| Value::from(s.to_uppercase()))
}

/// `string::split(s, sep)` (groq-js `string.ts:29-48`): an empty `s` gives
/// `[]`; an empty `sep` splits into code points (`Array.from`); otherwise
/// JavaScript `String.prototype.split`. A Rust `&str` holds no lone
/// surrogates, so splitting on UTF-8 bytes finds exactly the UTF-16 matches.
/// `O(n)`.
pub(crate) fn split(text: &Value, separator: &Value) -> Value {
    let (Some(text), Some(separator)) = (text.as_str(), separator.as_str()) else {
        return Value::Null;
    };
    if text.is_empty() {
        return Value::array(Vec::new());
    }
    let parts: Vec<Value> = if separator.is_empty() {
        let mut buf = [0; 4];
        text.chars()
            .map(|c| Value::from(&*c.encode_utf8(&mut buf)))
            .collect()
    } else {
        text.split(separator).map(Value::from).collect()
    };
    Value::array(parts)
}

/// `string::startsWith(s, prefix)` (groq-js `string.ts:50-63`). `O(|prefix|)`.
pub(crate) fn starts_with(text: &Value, prefix: &Value) -> Value {
    match (text.as_str(), prefix.as_str()) {
        (Some(text), Some(prefix)) => Value::Bool(text.starts_with(prefix)),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::{lower, split, starts_with, upper};
    use crate::value::{DateTime, Value};

    fn s(text: &str) -> Value {
        Value::from(text)
    }

    fn strings(items: &[&str]) -> Value {
        Value::array(items.iter().map(|t| s(t)).collect::<Vec<_>>())
    }

    #[test]
    fn case_mapping_is_full_unicode_like_javascript() {
        // Expected values from V8 (`node -e`): `"ΑΣ".toLowerCase()` etc.
        assert_eq!(lower(&s("ΑΣ")), s("ας"));
        assert_eq!(lower(&s("Σ")), s("σ"));
        assert_eq!(lower(&s("ΑΣ Α")), s("ας α"));
        assert_eq!(lower(&s("ΑΣ.")), s("ας."));
        assert_eq!(lower(&s("ΑΣΑ")), s("ασα"));
        assert_eq!(lower(&s("Α.Σ")), s("α.ς"));
        assert_eq!(lower(&s("1Σ")), s("1σ"));
        assert_eq!(lower(&s("ΑΣ\u{301}")), s("ας\u{301}"));
        assert_eq!(lower(&s("ΑΣ\u{ad}Α")), s("ασ\u{ad}α"));
        assert_eq!(lower(&s("İ")), s("i\u{307}"));
        assert_eq!(lower(&s("ÀB")), s("àb"));
        assert_eq!(upper(&s("ß")), s("SS"));
        assert_eq!(upper(&s("ﬁ")), s("FI"));
        assert_eq!(upper(&s("àb")), s("ÀB"));
    }

    #[test]
    fn case_mapping_of_a_non_string_is_null() {
        let instant = DateTime::parse("2020-01-01T00:00:00Z").map_or(Value::Null, Value::from);
        for value in [
            Value::Null,
            Value::from(true),
            Value::from(1.0),
            strings(&["A"]),
            instant,
        ] {
            assert_eq!(lower(&value), Value::Null);
            assert_eq!(upper(&value), Value::Null);
        }
    }

    #[test]
    fn split_follows_javascript() {
        assert_eq!(split(&s(""), &s(",")), strings(&[]));
        assert_eq!(split(&s(""), &s("")), strings(&[]));
        assert_eq!(split(&s(","), &s(",")), strings(&["", ""]));
        assert_eq!(split(&s(",a,b,"), &s(",")), strings(&["", "a", "b", ""]));
        assert_eq!(split(&s("a--b"), &s("--")), strings(&["a", "b"]));
        assert_eq!(split(&s("abc"), &s("x")), strings(&["abc"]));
        assert_eq!(split(&s("aé😀"), &s("")), strings(&["a", "é", "😀"]));
    }

    #[test]
    fn split_of_a_non_string_is_null() {
        for bad in [
            Value::Null,
            Value::from(42.0),
            strings(&["a"]),
            Value::from(true),
        ] {
            assert_eq!(split(&s("a"), &bad), Value::Null);
            assert_eq!(split(&bad, &s(",")), Value::Null);
        }
    }

    #[test]
    fn starts_with_compares_prefixes() {
        assert_eq!(starts_with(&s("foobar"), &s("foo")), Value::Bool(true));
        assert_eq!(starts_with(&s("foobar"), &s("")), Value::Bool(true));
        assert_eq!(starts_with(&s("foo"), &s("foobar")), Value::Bool(false));
        assert_eq!(starts_with(&s("foo"), &Value::Null), Value::Null);
        assert_eq!(starts_with(&Value::from(1.0), &s("1")), Value::Null);
    }
}
