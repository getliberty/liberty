//! The storage layouts under test and the shadow projection.
//!
//! | layout | `body` | fields read through |
//! |---|---|---|
//! | `l-json` | `json` (server validates) | `(body::jsonb)` |
//! | `l-text` | `text` (no validation) | `(body::jsonb)` |
//! | `l-text-shadow` | `text` + `idx jsonb` | `idx` (never returned) |
//!
//! The DDL is `liberty_write.install_layout` (`sql/candidate_schema.sql`);
//! this file is the one home of the field expression and of the fields the
//! shadow holds.

use liberty_value::{Object, Value};

/// A candidate `documents` layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[expect(
    clippy::enum_variant_names,
    reason = "WPD names them L-json, L-text, L-text-shadow"
)]
pub(crate) enum Layout {
    /// `body json COMPRESSION lz4`.
    LJson,
    /// `body text COMPRESSION lz4`.
    LText,
    /// `body text COMPRESSION lz4` plus the narrow `idx jsonb`.
    LTextShadow,
}

/// The fields filters and orders use, as paths: the shadow holds exactly
/// these (when present), nested as in the document.
pub(crate) const SHADOW_PATHS: [&[&str]; 5] = [
    &["title"],
    &["slug", "current"],
    &["category", "_ref"],
    &["publishedAt"],
    &["rating"],
];

impl Layout {
    /// Every layout, in report order.
    pub(crate) const ALL: [Self; 3] = [Self::LJson, Self::LText, Self::LTextShadow];

    /// The name `install_layout` and `commit_txn` know it by.
    pub(crate) fn sql_name(self) -> &'static str {
        match self {
            Self::LJson => "l_json",
            Self::LText => "l_text",
            Self::LTextShadow => "l_text_shadow",
        }
    }

    /// The expression filters, orders and indexes read fields through.
    pub(crate) fn doc_expr(self) -> &'static str {
        match self {
            Self::LJson | Self::LText => "(body::jsonb)",
            Self::LTextShadow => "idx",
        }
    }

    /// Whether writes carry the shadow projection.
    pub(crate) fn has_shadow(self) -> bool {
        self == Self::LTextShadow
    }

    /// The shadow of `doc` as JSON text, for layouts that have one.
    pub(crate) fn shadow_text(self, doc: &Value) -> Option<String> {
        self.has_shadow().then(|| shadow(doc).to_json_string())
    }
}

/// The projection of `doc` onto [`SHADOW_PATHS`]. `O(paths × depth)`.
pub(crate) fn shadow(doc: &Value) -> Value {
    let mut out = Object::new();
    for path in SHADOW_PATHS {
        if let Some(value) = lookup(doc, path) {
            place(&mut out, path, value.clone());
        }
    }
    Value::Object(out)
}

fn lookup<'a>(doc: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(doc, |value, key| value.get(key))
}

fn place(out: &mut Object, path: &[&str], value: Value) {
    match path {
        [] => {}
        [last] => {
            out.insert(*last, value);
        }
        [first, rest @ ..] => {
            if !matches!(out.get(first), Some(Value::Object(_))) {
                out.insert(*first, Value::Object(Object::new()));
            }
            if let Some(Value::Object(inner)) = out.get_mut(first) {
                place(inner, rest, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_value::Value;

    use super::shadow;

    #[test]
    fn shadow_keeps_only_the_indexed_paths() {
        let doc = Value::from_slice(
            br#"{"_id":"a","title":"t","slug":{"_type":"slug","current":"s"},"body":[1],"rating":3}"#,
        )
        .unwrap();
        assert_eq!(
            shadow(&doc).to_json_string(),
            r#"{"title":"t","slug":{"current":"s"},"rating":3}"#
        );
    }
}
