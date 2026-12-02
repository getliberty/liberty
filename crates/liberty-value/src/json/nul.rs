//! Where JSON text decodes to U+0000, which PostgreSQL text and `jsonb`
//! cannot hold: the one scanner for documents held as text (the seed
//! import, staged asset fields). A [`crate::Value`] is checked by its
//! writer instead ([`crate::Value::to_json_string_without_nul`],
//! [`crate::Value::check_no_nul`]); the database's own guard is the SQL
//! function `body_has_no_nul_escape`, the same rule.

/// The byte offset of the first `\u0000` escape in `json`, which must be
/// valid JSON text (a raw U+0000 byte is invalid JSON, refused by every
/// parser before this runs). An escape counts only when its backslash is
/// itself unescaped: `\\u0000` is a backslash followed by the text
/// `u0000`. O(len): each candidate looks back over its own run of
/// backslashes only, and runs of different candidates do not overlap.
pub fn json_nul_at(json: &str) -> Option<usize> {
    let bytes = json.as_bytes();
    json.match_indices("\\u0000").map(|(at, _)| at).find(|&at| {
        let run = bytes[..=at]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count();
        run % 2 == 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_unescaped_nul_escape_in_strings_and_keys() {
        for (json, at) in [
            (r#"{"a":"\u0000"}"#, Some(6)),
            (r#"{"k\u0000":1}"#, Some(3)),
            (r#"["x\\\u0000"]"#, Some(5)),
            (r#"["\\u0000","\u0000"]"#, Some(12)),
            (r#"{"a":"\\u0000"}"#, None),
            (r#"{"a":"\\\\u0000"}"#, None),
            (r#"{"a":"\u0001","b":"u0000"}"#, None),
            ("", None),
        ] {
            assert_eq!(json_nul_at(json), at, "{json}");
        }
    }
}
