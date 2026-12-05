//! Bound GROQ parameters (`$p0`, `$p1`, …) and safe GROQ attribute access;
//! identifier and string-literal rules come from `liberty-groq`.
//!
//! No user or specification value is ever spliced into GROQ text: every literal,
//! variable, `_type` tag, ID, and slice bound goes through [`ParamBag::bind`].

use std::collections::BTreeMap;

use liberty_groq::{is_plain_identifier, write_string_literal};
use serde_json::Value;

/// Collects bound GROQ parameters in deterministic order (`p0`, `p1`, …).
#[derive(Debug, Default)]
pub(super) struct ParamBag {
    params: BTreeMap<String, Value>,
    next: usize,
}

impl ParamBag {
    /// Binds `value` to a fresh `$pN` parameter and returns `"$pN"`.
    pub(super) fn bind(&mut self, value: Value) -> String {
        let name = format!("p{}", self.next);
        self.next += 1;
        let reference = format!("${name}");
        self.params.insert(name, value);
        reference
    }

    pub(super) fn into_map(self) -> BTreeMap<String, Value> {
        self.params
    }
}

/// Writes a root-level attribute access (`attr` or `@["attr"]`).
pub(super) fn write_root_attr(out: &mut String, attr: &str) {
    if is_plain_identifier(attr) {
        out.push_str(attr);
    } else {
        out.push_str("@[");
        write_string_literal(out, attr);
        out.push(']');
    }
}

/// Appends a member access onto an existing path (`base.attr`, `base->attr`, or
/// `base["attr"]`). When `base` is empty, writes a root attribute access.
pub(super) fn append_member_attr(out: &mut String, base: &str, attr: &str, after_deref: bool) {
    if base.is_empty() {
        write_root_attr(out, attr);
        return;
    }
    out.push_str(base);
    if is_plain_identifier(attr) {
        if !after_deref {
            out.push('.');
        }
        out.push_str(attr);
    } else {
        out.push('[');
        write_string_literal(out, attr);
        out.push(']');
    }
}

#[cfg(test)]
mod tests {
    use super::{append_member_attr, is_plain_identifier, write_root_attr, write_string_literal};

    /// Quotes, backslash, every control-character form and non-ASCII text
    /// are written exactly as before the writer moved to `liberty-groq`.
    #[test]
    fn string_literals_escape_like_json_stringify() {
        let cases = [
            ("", r#""""#),
            ("plain", r#""plain""#),
            ("a\"b", r#""a\"b""#),
            ("back\\slash", r#""back\\slash""#),
            ("\n\r\t\u{8}\u{c}", r#""\n\r\t\b\f""#),
            ("\u{0}\u{1}\u{1f}", r#""\u0000\u0001\u001f""#),
            ("\u{7f}é🚀\u{2028}/", "\"\u{7f}é🚀\u{2028}/\""),
            ("'single'", r#""'single'""#),
        ];
        for (text, want) in cases {
            let mut out = String::new();
            write_string_literal(&mut out, text);
            assert_eq!(out, want, "{text:?}");
        }
    }

    #[test]
    fn identifiers_follow_the_groq_lexer() {
        for name in ["true", "false", "null", "in", "match", "asc", "desc", "fn"] {
            assert!(!is_plain_identifier(name), "{name}");
        }
        for name in ["", "1a", "a b", "é", "a.b"] {
            assert!(!is_plain_identifier(name), "{name:?}");
        }
        for name in ["a", "_", "A_1", "fname", "inner", "nullable"] {
            assert!(is_plain_identifier(name), "{name}");
        }
    }

    #[test]
    fn keywords_and_special_names_use_bracket_access() {
        assert!(is_plain_identifier("title"));
        assert!(is_plain_identifier("_id"));
        assert!(!is_plain_identifier("in"));
        assert!(!is_plain_identifier("my-field"));

        let mut root = String::new();
        write_root_attr(&mut root, "in");
        assert_eq!(root, r#"@["in"]"#);

        let mut nested = String::new();
        append_member_attr(&mut nested, "author->", "my-field", true);
        assert_eq!(nested, r#"author->["my-field"]"#);
    }
}
