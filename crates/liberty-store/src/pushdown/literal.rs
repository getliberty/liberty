//! GROQ constants as SQL: bound values, and a constant searched for in the
//! stored text.

use std::sync::Arc;

use liberty_groq::Scalar;

use super::planner::{Bind, Binds};

/// `value` as a `jsonb` expression.
pub(super) fn json_literal(value: &Scalar, binds: &mut Binds) -> String {
    match value {
        Scalar::Null => "'null'::jsonb".to_owned(),
        Scalar::Bool(b) => format!("to_jsonb({}::bool)", binds.push(Bind::Bool(*b))),
        Scalar::Number(n) => format!("to_jsonb({}::float8)", binds.push(Bind::Float(*n))),
        Scalar::String(s) => format!("to_jsonb({}::text)", binds.push(text(s))),
    }
}

pub(super) fn text(value: &str) -> Bind {
    Bind::Text(value.to_owned())
}

/// More ids than this are not searched for in the body text: each is a pass
/// over it.
const MAX_MENTIONS: usize = 8;

/// `body` names one of `ids` somewhere: implied by a reference to it, and
/// far cheaper than a parse. JSON can spell an id's characters only as they
/// are or as `\uXXXX`, so a body with such an escape is kept.
pub(super) fn mentions(body: &str, ids: &[Arc<str>], binds: &mut Binds) -> Option<String> {
    let plain = |id: &str| {
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if ids.len() > MAX_MENTIONS || !ids.iter().all(|id| plain(id)) {
        return None;
    }
    let mut any: Vec<String> = ids
        .iter()
        .map(|id| format!("strpos({body}, {}::text) > 0", binds.push(text(id))))
        .collect();
    any.push(format!("strpos({body}, '\\u') > 0"));
    Some(format!("({})", any.join(" OR ")))
}
