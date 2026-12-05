//! Converts a Sanity path in array form (`["body", {"_key": "a1"}, 3]`) to
//! mutator path text (`arrayToJSONMatchPath` in `@sanity/mutator`).

use liberty_value::{NumberText, Value};

use crate::matcher::probe::js_keys;

/// Converts path segments to a mutator path string.
///
/// Strings become attribute steps (quoted as `['...']` unless they start
/// with a lowercase letter, `_` or `$`), numbers become indices, and objects
/// become one `[key=="value"]` filter per primitive-valued key.
pub fn segments_to_path(segments: &[Value]) -> String {
    segments
        .iter()
        .enumerate()
        .map(|(i, segment)| segment_text(segment, i == 0))
        .collect()
}

fn segment_text(segment: &Value, leading: bool) -> String {
    match segment {
        Value::Number(n) => format!("[{}]", NumberText::new().string(*n)),
        Value::Object(map) => js_keys(map)
            .into_iter()
            .filter_map(|key| {
                map.get(key)
                    .and_then(primitive_text)
                    .map(|v| format!("[{key}==\"{v}\"]"))
            })
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| primitive_text(item).map(|v| format!("[{i}==\"{v}\"]")))
            .collect(),
        Value::String(s) if is_dottable(s) => {
            if leading {
                s.to_string()
            } else {
                format!(".{s}")
            }
        }
        Value::String(s) => format!("['{s}']"),
        Value::Bool(b) => format!("['{b}']"),
        Value::Null => "['null']".to_owned(),
    }
}

/// `/^[a-z_$]+/`: only the first character matters.
fn is_dottable(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_' || c == '$')
}

fn primitive_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.to_string()),
        Value::Number(n) => Some(NumberText::new().string(*n).to_owned()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}
