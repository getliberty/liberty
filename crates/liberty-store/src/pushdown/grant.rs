//! Translates a [`ReadAccess`] / [`ReadGrant`] into a SQL predicate over a
//! raw candidate or overlay-peer row.
//!
//! Grants always evaluate against the **stored** document (`Shape::Raw`) before
//! perspective presentation, using the row's qualifier (`d.` for candidates,
//! `x.` for overlay peer probes). When pushdown cannot represent the grant
//! exactly, [`GrantSql::exact`] is `false` so the planner withholds `LIMIT` and
//! overlay anti-joins, and `PgSource` enforces [`ReadAccess::allows_doc`] in
//! Rust as the exact residual filter.

use super::constraint_sql::{Pushed, push_on};
use super::planner::Binds;
use super::view::{Row, RowTarget};
use crate::documents::{ReadAccess, ReadGrant};

/// The SQL form of a [`ReadAccess`] predicate over one table alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrantSql {
    /// A SQL boolean expression, or `None` when no SQL predicate is pushed.
    pub(crate) sql: Option<String>,
    /// Whether `sql` (or its absence) is exact — i.e., every row accepted by
    /// SQL satisfies [`ReadAccess::allows_doc`] without residual filtering.
    pub(crate) exact: bool,
}

/// Compiles `access` into a SQL predicate on `row` (stored columns, never
/// overlay-presented ones).
pub(crate) fn push_access(access: &ReadAccess, row: Row, binds: &mut Binds) -> GrantSql {
    match access {
        ReadAccess::All => GrantSql {
            sql: None,
            exact: true,
        },
        ReadAccess::PublicRootIds => GrantSql {
            sql: Some(format!("strpos({}id, '.') = 0", row.qualifier)),
            exact: true,
        },
        ReadAccess::Nothing => GrantSql {
            sql: Some("false".to_owned()),
            exact: true,
        },
        ReadAccess::Granted(grant) => push_grant(grant, row, binds),
    }
}

/// Compiles `grant`'s conservative pushdown constraint against raw row `row`.
fn push_grant(grant: &ReadGrant, row: Row, binds: &mut Binds) -> GrantSql {
    if grant.is_allow_all() {
        return GrantSql {
            sql: None,
            exact: true,
        };
    }
    if grant.is_deny_all() {
        return GrantSql {
            sql: Some("false".to_owned()),
            exact: true,
        };
    }
    let Some(constraint) = grant.pushdown_constraint() else {
        return GrantSql {
            sql: None,
            exact: false,
        };
    };
    let target = RowTarget::raw(row);
    match push_on(constraint, &target, binds) {
        Pushed::Exact { sql, .. } => GrantSql {
            sql: Some(sql),
            exact: grant.is_pushdown_exact(),
        },
        Pushed::Superset(sql) => GrantSql { sql, exact: false },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_groq::{AttrPath, CompareOp, Constraint, Key, PathPattern, Scalar, parse};

    use super::push_access;
    use crate::documents::{ReadAccess, ReadGrant};
    use crate::pushdown::planner::Binds;
    use crate::pushdown::view::{CANDIDATE, OVERLAY_PEER};

    #[test]
    fn exact_grant_pushes_against_stored_columns_on_both_aliases() {
        let constraint = Constraint::And(vec![
            Constraint::TypeIn(vec![Arc::from("post")]),
            Constraint::IdMatches(Arc::new(PathPattern::new("drafts.**"))),
        ]);
        let query = Arc::new(parse(r#"_type == "post" && _id in path("drafts.**")"#).unwrap());
        let access = ReadAccess::Granted(ReadGrant::from_compiled(
            Some(constraint),
            true,
            vec![(
                r#"_type == "post" && _id in path("drafts.**")"#.into(),
                query,
            )],
            liberty_groq::Caller::default(),
        ));

        let mut d_binds = Binds::default();
        let d = push_access(&access, CANDIDATE, &mut d_binds);
        assert!(d.exact);
        let d_sql = d.sql.unwrap();
        assert!(d_sql.contains("d.type = $1::text"), "{d_sql}");
        assert!(d_sql.contains("d.id >= $3::text"), "{d_sql}");

        let mut x_binds = Binds::default();
        let x = push_access(&access, OVERLAY_PEER, &mut x_binds);
        assert!(x.exact);
        let x_sql = x.sql.unwrap();
        assert!(x_sql.contains("x.type = $1::text"), "{x_sql}");
        assert!(x_sql.contains("x.id >= $3::text"), "{x_sql}");
    }

    #[test]
    fn non_exact_grant_marks_exact_false_while_keeping_superset_sql() {
        let constraint = Constraint::Compare {
            path: AttrPath::new(vec![Key::from("_type")]),
            op: CompareOp::Eq,
            value: Scalar::String(Arc::from("post")),
        };
        let query = Arc::new(parse(r#"_type == "post" && "open" in tags"#).unwrap());
        let access = ReadAccess::Granted(ReadGrant::from_compiled(
            Some(constraint),
            false,
            vec![(r#"_type == "post" && "open" in tags"#.into(), query)],
            liberty_groq::Caller::default(),
        ));

        let mut binds = Binds::default();
        let pushed = push_access(&access, CANDIDATE, &mut binds);
        assert!(!pushed.exact);
        assert_eq!(pushed.sql.as_deref(), Some("d.type = $1::text"));
    }
}
