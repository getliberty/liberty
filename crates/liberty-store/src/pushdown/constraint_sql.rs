//! `Constraint` → SQL predicate on the candidate row (task R2).
//!
//! Truth mapping (checked by `tests/it/query/pushdown_props.rs` against
//! `Constraint::matches`): a pushed predicate is SQL `TRUE` exactly when
//! the GROQ expression is `true`. Leaves are written so that SQL `NULL`
//! only stands for GROQ `false` (a missing attribute compared with `==`)
//! or GROQ null (an undefined order comparison); `Not` is pushed only over
//! *two-valued* subtrees (never null in GROQ) and spelled `IS NOT TRUE`, so
//! a `NULL` there negates like `false`. Leaves stay index-friendly
//! (`expr op $n`) because `NULL` already rejects in `WHERE`.
//!
//! `O(nodes)` time; binds of a part that is dropped are truncated away.

use liberty_groq::{AttrPath, CompareOp, Constraint, PathPattern, Scalar};
use liberty_value::bytes_sort_like_utf16;

use super::order::utf16_order;
use super::planner::{Bind, Binds};
use super::view::{Operand, RowTarget, ScanView};

/// A constraint in SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pushed {
    /// SQL `TRUE` iff the constraint is `true`.
    Exact {
        sql: String,
        /// The constraint is never null in GROQ (safe under `Not`).
        two_valued: bool,
    },
    /// Implied by the constraint (`None`: nothing could be pushed).
    Superset(Option<String>),
}

/// A conjunction (the `constraints` of a scan request).
pub(crate) fn push_all(parts: &[Constraint], view: &ScanView, binds: &mut Binds) -> Pushed {
    push_all_on(parts, &RowTarget::candidate(view), binds)
}

fn push_all_on(parts: &[Constraint], target: &RowTarget<'_>, binds: &mut Binds) -> Pushed {
    let mut sql = Vec::with_capacity(parts.len());
    let mut exact = true;
    let mut two_valued = true;
    for part in parts {
        match push_on(part, target, binds) {
            Pushed::Exact {
                sql: s,
                two_valued: tv,
            } => {
                sql.push(s);
                two_valued &= tv;
            }
            Pushed::Superset(part) => {
                exact = false;
                sql.extend(part);
            }
        }
    }
    let joined = (!sql.is_empty()).then(|| format!("({})", sql.join(" AND ")));
    if exact {
        Pushed::Exact {
            sql: joined.unwrap_or_else(|| "true".to_owned()),
            two_valued,
        }
    } else {
        Pushed::Superset(joined)
    }
}

/// Pushes one constraint against `target` (candidate or overlay-peer row).
pub(crate) fn push_on(
    constraint: &Constraint,
    target: &RowTarget<'_>,
    binds: &mut Binds,
) -> Pushed {
    match constraint {
        Constraint::TypeIn(names) => member(&target.type_column(), names, binds),
        Constraint::IdIn(ids) => member(&target.presented_id(), ids, binds),
        Constraint::IdMatches(pattern) => id_matches(&target.presented_id(), pattern, binds),
        Constraint::Defined(path) => defined(target, path),
        Constraint::Compare { path, op, value } => match target.operand(path) {
            Some(operand) => compare(&operand, *op, value, binds),
            None => Pushed::Superset(None),
        },
        Constraint::And(parts) => push_all_on(parts, target, binds),
        Constraint::Or(parts) => {
            let mark = binds.len();
            let mut sql = Vec::with_capacity(parts.len());
            let mut two_valued = true;
            for part in parts {
                if let Pushed::Exact {
                    sql: s,
                    two_valued: tv,
                } = push_on(part, target, binds)
                {
                    sql.push(s);
                    two_valued &= tv;
                } else {
                    binds.truncate(mark);
                    return Pushed::Superset(None);
                }
            }
            if sql.is_empty() {
                return exact("false", true);
            }
            exact(&format!("({})", sql.join(" OR ")), two_valued)
        }
        Constraint::Not(inner) => {
            let mark = binds.len();
            match push_on(inner, target, binds) {
                Pushed::Exact {
                    sql,
                    two_valued: true,
                } => exact(&format!("(({sql}) IS NOT TRUE)"), true),
                Pushed::Exact { .. } | Pushed::Superset(_) => {
                    binds.truncate(mark);
                    Pushed::Superset(None)
                }
            }
        }
    }
}

fn exact(sql: &str, two_valued: bool) -> Pushed {
    Pushed::Exact {
        sql: sql.to_owned(),
        two_valued,
    }
}

/// `column in [values…]` over a never-null string column.
fn member(column: &str, values: &[std::sync::Arc<str>], binds: &mut Binds) -> Pushed {
    match values {
        [] => exact("false", true),
        [one] => exact(&format!("{column} = {}::text", binds.push(text(one))), true),
        many => {
            let array = many.iter().map(ToString::to_string).collect();
            let array = binds.push(Bind::TextArray(array));
            exact(&format!("{column} = ANY({array}::text[])"), true)
        }
    }
}

fn defined(target: &RowTarget<'_>, path: &AttrPath) -> Pushed {
    match target.operand(path) {
        Some(Operand::Ascii(_) | Operand::Text(_)) => exact("true", true),
        Some(Operand::Json(e)) => exact(&format!("jsonb_typeof({e}) <> 'null'"), true),
        None => Pushed::Superset(None),
    }
}

/// `operand op value` in GROQ semantics.
fn compare(operand: &Operand, op: CompareOp, value: &Scalar, binds: &mut Binds) -> Pushed {
    let symbol = match op {
        CompareOp::Eq => "=",
        CompareOp::NotEq => "<>",
        CompareOp::Lt => "<",
        CompareOp::LtEq => "<=",
        CompareOp::Gt => ">",
        CompareOp::GtEq => ">=",
    };
    let ordering = !matches!(op, CompareOp::Eq | CompareOp::NotEq);
    // GROQ makes a non-finite number null (`Value::number`).
    let value = match value {
        Scalar::Number(n) if !n.is_finite() => &Scalar::Null,
        other => other,
    };
    let sql = match (operand, value) {
        (Operand::Text(column), Scalar::String(s)) if ordering => {
            string_order(column, symbol, s, binds)
        }
        (Operand::Ascii(column) | Operand::Text(column), Scalar::String(s)) => {
            format!("{column} {symbol} {}::text", binds.push(text(s)))
        }
        // A string is never equal or ordered against another type.
        (Operand::Ascii(_) | Operand::Text(_), _) => (op == CompareOp::NotEq).to_string(),
        (Operand::Json(e), _) if ordering => match value {
            Scalar::Null => "false".to_owned(),
            Scalar::Bool(b) => format!(
                "(jsonb_typeof({e}) = 'boolean' AND {e} {symbol} to_jsonb({}::bool))",
                binds.push(Bind::Bool(*b))
            ),
            Scalar::Number(n) => format!(
                "liberty_sql.groq_number({e}) {symbol} {}::float8",
                binds.push(Bind::Float(*n))
            ),
            Scalar::String(s) => {
                let left = format!("(({e} #>> '{{}}') COLLATE \"C\")");
                let order = string_order(&left, symbol, s, binds);
                format!("(jsonb_typeof({e}) = 'string' AND {order})")
            }
        },
        (Operand::Json(e), _) => json_equality(e, op == CompareOp::Eq, value, binds),
    };
    exact(&sql, !ordering)
}

/// `left op bound` in GROQ string order (UTF-16 code units), `left` a text
/// expression in collation "C". A bound without a character at or above
/// U+E000 orders by bytes exactly like that ([`bytes_sort_like_utf16`]),
/// so it compares inline (index-friendly); any other bound compares both
/// sides through [`utf16_order`].
fn string_order(left: &str, symbol: &str, bound: &str, binds: &mut Binds) -> String {
    let right = format!("{}::text", binds.push(text(bound)));
    if bytes_sort_like_utf16(bound) {
        format!("{left} {symbol} {right}")
    } else {
        format!("{} {symbol} {}", utf16_order(left), utf16_order(&right))
    }
}

/// `e == value` (or `!=` when `!equal`), never null in GROQ: for `==` a
/// SQL `NULL` (missing attribute) means false; `!=` is spelled `NULL`-free.
fn json_equality(e: &str, equal: bool, value: &Scalar, binds: &mut Binds) -> String {
    let literal = match value {
        Scalar::Null => {
            return if equal {
                format!("({e} IS NULL OR {e} = 'null'::jsonb)")
            } else {
                format!("{e} <> 'null'::jsonb")
            };
        }
        Scalar::Number(n) => {
            let n = binds.push(Bind::Float(*n));
            let eq = format!("liberty_sql.groq_number({e}) = {n}::float8");
            return if equal {
                eq
            } else {
                format!("(({eq}) IS NOT TRUE)")
            };
        }
        Scalar::Bool(b) => format!("to_jsonb({}::bool)", binds.push(Bind::Bool(*b))),
        Scalar::String(s) => format!("to_jsonb({}::text)", binds.push(text(s))),
    };
    if equal {
        format!("{e} = {literal}")
    } else {
        format!("({e} IS NULL OR {e} <> {literal})")
    }
}

fn text(value: &str) -> Bind {
    Bind::Text(value.to_owned())
}

/// `_id in path(pattern)` on the presented-id column: an anchored regular
/// expression mirroring `PathPattern::matches` (a segment is
/// `[A-Za-z0-9_][A-Za-z0-9_-]*`, `*` one segment, `**` one or more), plus
/// the byte range of its literal prefix so a B-tree index can serve it.
fn id_matches(column: &str, pattern: &PathPattern, binds: &mut Binds) -> Pushed {
    const SEGMENT: &str = "[A-Za-z0-9_][A-Za-z0-9_-]*";
    let mut regex = String::from("^");
    let mut prefix = String::new();
    let mut literal_so_far = true;
    for (index, part) in pattern.as_str().split('.').enumerate() {
        if index > 0 {
            regex.push_str("\\.");
        }
        match part {
            "*" => regex.push_str(SEGMENT),
            "**" => {
                regex.push_str(SEGMENT);
                regex.push_str("(\\.");
                regex.push_str(SEGMENT);
                regex.push_str(")*");
            }
            // A valid literal segment is a pattern matching itself; an
            // invalid one makes the whole pattern match nothing.
            literal if PathPattern::new(literal).matches(literal) => {
                regex.push_str(literal);
                if literal_so_far {
                    prefix.push_str(literal);
                    prefix.push('.');
                }
                continue;
            }
            _ => return exact("false", true),
        }
        literal_so_far = false;
    }
    if literal_so_far {
        let id = binds.push(text(pattern.as_str()));
        return exact(&format!("{column} = {id}::text"), true);
    }
    regex.push('$');
    let regex = binds.push(Bind::Text(regex));
    if prefix.is_empty() {
        return exact(&format!("{column} ~ {regex}::text"), true);
    }
    // Every match starts with `prefix` (ending in `.`); `/` follows `.`.
    let upper = format!("{}/", &prefix[..prefix.len() - 1]);
    let low = binds.push(Bind::Text(prefix));
    let high = binds.push(Bind::Text(upper));
    exact(
        &format!(
            "({column} >= {low}::text AND {column} < {high}::text AND {column} ~ {regex}::text)"
        ),
        true,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::Perspective;
    use liberty_groq::{AttrPath, CompareOp, Constraint, Key, PathPattern, Scalar};

    use super::{Pushed, push_all};
    use crate::documents::ReadAccess;
    use crate::pushdown::planner::Binds;
    use crate::pushdown::view::ScanView;

    fn pushed(constraints: &[Constraint]) -> (Pushed, usize) {
        let view = ScanView::new(1, &Perspective::Raw, ReadAccess::All);
        let mut binds = Binds::default();
        (push_all(constraints, &view, &mut binds), binds.len())
    }

    fn compare(key: &str, op: CompareOp, value: Scalar) -> Constraint {
        Constraint::Compare {
            path: AttrPath::new(vec![Key::from(key)]),
            op,
            value,
        }
    }

    #[test]
    fn string_ranges_remap_only_for_bounds_at_or_above_u_e000() {
        let sql = |key: &str, bound: &str| {
            let range = compare(key, CompareOp::Lt, Scalar::String(Arc::from(bound)));
            match pushed(&[range]).0 {
                Pushed::Exact { sql, .. } => sql,
                other @ Pushed::Superset(_) => panic!("{other:?}"),
            }
        };
        assert_eq!(
            sql("title", "é中"),
            "((jsonb_typeof((d.doc -> 'title')) = 'string' AND \
             (((d.doc -> 'title') #>> '{}') COLLATE \"C\") < $1::text))"
        );
        assert_eq!(
            sql("title", "😀"),
            "((jsonb_typeof((d.doc -> 'title')) = 'string' AND \
             liberty_sql.utf16_order_bytes((((d.doc -> 'title') #>> '{}') COLLATE \"C\")) \
             < liberty_sql.utf16_order_bytes($1::text)))"
        );
        assert_eq!(
            sql("_type", "\u{FFFD}"),
            "(liberty_sql.utf16_order_bytes(d.type) < liberty_sql.utf16_order_bytes($1::text))"
        );
        assert_eq!(sql("_type", "t"), "(d.type < $1::text)");
        assert_eq!(sql("_id", "\u{FFFD}"), "(d.id < $1::text)");
    }

    #[test]
    fn not_over_a_range_is_dropped_with_its_binds() {
        let range = compare("n", CompareOp::Lt, Scalar::Number(1.0));
        let (result, binds) = pushed(&[Constraint::Not(Box::new(range))]);
        assert_eq!(result, Pushed::Superset(None));
        assert_eq!(binds, 0);
    }

    #[test]
    fn id_patterns_compile_to_ranges_and_regexes() {
        let pattern = |p: &str| Constraint::IdMatches(Arc::new(PathPattern::new(p)));
        let (result, binds) = pushed(&[pattern("drafts.**")]);
        let Pushed::Exact { sql, .. } = result else {
            panic!("{result:?}")
        };
        assert!(sql.contains("d.id >= $2::text AND d.id < $3::text AND d.id ~ $1::text"));
        assert_eq!(binds, 3);
        assert_eq!(
            pushed(&[pattern("a.b*")]).0,
            Pushed::Exact {
                sql: "(false)".into(),
                two_valued: true
            }
        );
    }
}
