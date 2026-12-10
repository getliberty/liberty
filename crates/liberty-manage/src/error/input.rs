//! [`InputError`]: input that does not decode as a command's input type,
//! reported by field and expectation, never by the value that was sent.

use serde_path_to_error::Segment;

/// Input that does not decode as the command's input type: where, and what
/// was expected there, never the value that was sent. A token pasted into
/// the wrong field must not come back in an answer, an MCP result or a log
/// line. Decoding comes before scope and authorization, so a refused input
/// is not audited.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid input at {path}: {problem}")]
pub struct InputError {
    /// The field path (`.`, `id`, `origins.2`): field names, variants and
    /// indexes from the schema, and the keys of a map-valued field; never
    /// the unknown field or variant itself, which the caller chose.
    path: String,
    /// serde's kind of refusal and what it expected, from the schema.
    problem: String,
}

impl InputError {
    /// The refusal of `decoding`, without the value it refused.
    pub(crate) fn of(decoding: &serde_path_to_error::Error<serde_json::Error>) -> Self {
        let message = decoding.inner().to_string();
        let mut segments: Vec<&Segment> = decoding.path().iter().collect();
        // serde_path_to_error records an unknown key or variant as the last
        // segment: it is input, not schema.
        if message.starts_with("unknown field") || message.starts_with("unknown variant") {
            segments.pop_if(|last| matches!(last, Segment::Map { .. } | Segment::Enum { .. }));
        }
        let path = segments
            .iter()
            .map(|segment| match segment {
                Segment::Seq { index } => index.to_string(),
                Segment::Map { key } => key.clone(),
                Segment::Enum { variant } => variant.clone(),
                Segment::Unknown => "?".to_owned(),
            })
            .collect::<Vec<_>>()
            .join(".");
        Self {
            path: if path.is_empty() {
                ".".to_owned()
            } else {
                path
            },
            problem: problem_of(&message),
        }
    }
}

/// serde's refusals that name a value (`invalid type: string "olsk_…",
/// expected u64`, ``unknown field `olsk_…`, expected `id` ``) keep their kind
/// and what they expected (after the last `, expected `, so a value that
/// holds those words is still cut off); those naming only a schema field
/// keep their text; any other (a type's own message) is `invalid value`.
fn problem_of(message: &str) -> String {
    const SCHEMA_ONLY: [&str; 2] = ["missing field", "duplicate field"];
    const VALUE_NAMING: [&str; 5] = [
        "invalid type",
        "invalid value",
        "invalid length",
        "unknown variant",
        "unknown field",
    ];
    if SCHEMA_ONLY.iter().any(|kind| message.starts_with(kind)) {
        return message.to_owned();
    }
    let Some(kind) = VALUE_NAMING.iter().find(|kind| message.starts_with(*kind)) else {
        return "invalid value".to_owned();
    };
    match message.rsplit_once(", expected ") {
        Some((_, expected)) => format!("{kind}; expected {expected}"),
        None => (*kind).to_owned(),
    }
}
