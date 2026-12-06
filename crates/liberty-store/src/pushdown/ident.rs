//! The one quoting function for attribute keys inlined into SQL; keys
//! must match `^[A-Za-z_][A-Za-z0-9_]*$` or are not pushed (task R2).
//!
//! Values are always bind parameters. Attribute keys are the only
//! user-derived text inlined into SQL, and only after [`quote_key`] accepted
//! them, so a key such as `a'); DROP TABLE x;--` is never pushed. Every
//! document expression (planner and [`index_ddl`](super::index_ddl)) is
//! built here from a document reference (`d.doc` in queries,
//! `(body::jsonb)` in index definitions) or a shadow reference (`d.idx`,
//! `idx`: the fields `documents::shadow` holds), so both spell it
//! identically.

use liberty_groq::Key;

use super::view::Operand;

/// The system timestamps: every stored document's shadow holds both as
/// strings (the `shadow_timestamps_are_strings` CHECK), perspectives never
/// rewrite them, and they are ASCII by construction (audit row
/// `store/system-timestamps-ascii`). Each is one of
/// `documents::shadow::SHADOW_KEYS`.
const SYSTEM_TIMESTAMPS: [&str; 2] = ["_createdAt", "_updatedAt"];

/// `'key'` when `key` is a plain identifier, `None` otherwise.
pub(crate) fn quote_key(key: &str) -> Option<String> {
    is_identifier(key).then(|| format!("'{key}'"))
}

/// Whether `name` matches `^[A-Za-z_][A-Za-z0-9_]*$`.
pub(crate) fn is_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The `jsonb` value at `keys` inside `doc` (`NULL` when a step is missing
/// or not an object, as GROQ's attribute access gives null); `None` when
/// a key is not an identifier or `keys` is empty.
pub(crate) fn json_path(doc: &str, keys: &[Key]) -> Option<String> {
    if keys.is_empty() {
        return None;
    }
    let mut sql = format!("({doc}");
    for key in keys {
        sql.push_str(" -> ");
        sql.push_str(&quote_key(key.as_str())?);
    }
    sql.push(')');
    Some(sql)
}

/// The operand of a system timestamp (`_createdAt`, `_updatedAt`) read
/// through the row's `shadow`: ASCII text in collation "C", never `NULL`;
/// `None` for any other key.
pub(crate) fn timestamp_operand(shadow: &str, key: &str) -> Option<Operand> {
    SYSTEM_TIMESTAMPS
        .contains(&key)
        .then(|| Operand::Ascii(format!("(({shadow} ->> '{key}') COLLATE \"C\")")))
}

#[cfg(test)]
mod tests {
    use liberty_groq::Key;

    use super::{SYSTEM_TIMESTAMPS, json_path, quote_key, timestamp_operand};
    use crate::documents::shadow::SHADOW_KEYS;
    use crate::pushdown::view::Operand;

    fn keys(names: &[&str]) -> Vec<Key> {
        names.iter().map(|name| Key::from(*name)).collect()
    }

    #[test]
    fn only_identifiers_are_quoted() {
        assert_eq!(quote_key("title").as_deref(), Some("'title'"));
        assert_eq!(quote_key("_a9").as_deref(), Some("'_a9'"));
        for bad in ["", "9a", "a-b", "a'b", "a b", "é", "a'); DROP TABLE x;--"] {
            assert_eq!(quote_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn paths_chain_arrows() {
        assert_eq!(
            json_path("d.doc", &keys(&["a", "b"])).as_deref(),
            Some("(d.doc -> 'a' -> 'b')")
        );
        assert_eq!(json_path("d.doc", &keys(&["a", "b'c"])), None);
        assert_eq!(json_path("d.doc", &[]), None);
        assert_eq!(
            timestamp_operand("d.idx", "_updatedAt"),
            Some(Operand::Ascii(
                "((d.idx ->> '_updatedAt') COLLATE \"C\")".into()
            ))
        );
        assert_eq!(timestamp_operand("d.idx", "_rev"), None);
        assert_eq!(timestamp_operand("d.idx", "title"), None);
    }

    #[test]
    fn timestamps_are_read_through_the_shadow() {
        for key in SYSTEM_TIMESTAMPS {
            assert!(SHADOW_KEYS.contains(&key), "{key} is not in the shadow");
        }
    }
}
