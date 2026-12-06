//! Keyset-paginated SQL plan for dataset export over `public.documents`.
//!
//! Uses `documents_pkey` `(dataset_id, id)` (`COLLATE "C"`) and
//! `documents_type_id` `(dataset_id, type, id)` with zero `OFFSET` and zero
//! `::jsonb` casts unless a filtered [`ReadAccess`] pushes a JSON predicate.
//! Every literal value is bound via [`Binds`] so sqlx's per-connection
//! prepared-statement cache reuses statements across pages.
//!
//! Built once per [`ExportSnapshot`](super::snapshot::ExportSnapshot) when the
//! snapshot resolves its [`ReadAccess`] (`store/export-query-per-page`): every
//! page reuses the prebuilt SQL strings, grant pushdown, and fixed binds,
//! binding only the page cursor.

use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{AssertSqlSafe, Postgres};

use crate::documents::ReadAccess;
use crate::pushdown::{Bind, Binds, CANDIDATE, push_access};

/// Prebuilt keyset-paginated export SQL and fixed binds for one export
/// snapshot, plus whether its SQL enforces the caller's [`ReadAccess`]
/// exactly (no Rust residual check needed).
#[derive(Debug, Clone)]
pub(super) struct ExportPlan {
    sql_first: String,
    sql_after: String,
    fixed_binds: Binds,
    grant_exact: bool,
}

impl ExportPlan {
    /// Builds `SELECT d.id, d.body FROM public.documents d WHERE ... ORDER BY d.id COLLATE "C" ASC LIMIT $k`
    /// once for an export snapshot: both the initial page (no cursor) and
    /// subsequent keyset pages (`d.id > $last::text COLLATE "C"`).
    pub(super) fn build(
        dataset_id: i32,
        access: &ReadAccess,
        types: Option<&[String]>,
        limit: i64,
    ) -> Self {
        let mut fixed_binds = Binds::default();
        let ds = fixed_binds.push(Bind::Int(dataset_id));
        let mut clauses = vec![format!("d.dataset_id = {ds}")];

        match types {
            Some([single]) => {
                let param = fixed_binds.push(Bind::Text(single.clone()));
                clauses.push(format!("d.type = {param}::text"));
            }
            Some(many) if !many.is_empty() => {
                let param = fixed_binds.push(Bind::TextArray(many.to_vec()));
                clauses.push(format!("d.type = ANY({param}::text[])"));
            }
            Some(_) | None => {}
        }

        let grant = push_access(access, CANDIDATE, &mut fixed_binds);
        if let Some(predicate) = grant.sql {
            clauses.push(format!("({predicate})"));
        }

        let limit_param = fixed_binds.push(Bind::BigInt(limit));
        let cursor_param = fixed_binds.len() + 1;
        let predicates = clauses.join(" AND ");
        let sql_first = format!(
            r#"SELECT d.id, d.body FROM public.documents d WHERE {predicates} ORDER BY d.id COLLATE "C" ASC LIMIT {limit_param}"#
        );
        let sql_after = format!(
            r#"SELECT d.id, d.body FROM public.documents d WHERE {predicates} AND d.id > ${cursor_param}::text COLLATE "C" ORDER BY d.id COLLATE "C" ASC LIMIT {limit_param}"#
        );

        Self {
            sql_first,
            sql_after,
            fixed_binds,
            grant_exact: grant.exact,
        }
    }

    /// Whether the SQL enforces the caller's [`ReadAccess`] exactly.
    pub(super) const fn grant_exact(&self) -> bool {
        self.grant_exact
    }

    /// The prebuilt SQL statement for a page starting after `after_id`.
    /// Zero allocations.
    pub(super) fn sql(&self, after_id: Option<&str>) -> &str {
        match after_id {
            None => &self.sql_first,
            Some(_) => &self.sql_after,
        }
    }

    /// Binds fixed snapshot parameters and the optional page cursor onto a
    /// `sqlx` query without rebuilding SQL or re-running grant pushdown.
    pub(super) fn page_query<'q>(
        &'q self,
        after_id: Option<&'q str>,
    ) -> Query<'q, Postgres, PgArguments> {
        let query = self
            .fixed_binds
            .apply(sqlx::query(AssertSqlSafe(self.sql(after_id))));
        match after_id {
            Some(cursor) => query.bind(cursor),
            None => query,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_groq::{Constraint, parse};

    use super::ExportPlan;
    use crate::documents::{ReadAccess, ReadGrant};

    #[test]
    fn builds_keyset_query_for_all_public_and_type_filters() {
        let full = ExportPlan::build(7, &ReadAccess::All, None, 501);
        assert!(full.grant_exact());
        assert_eq!(
            full.sql(None),
            r#"SELECT d.id, d.body FROM public.documents d WHERE d.dataset_id = $1 ORDER BY d.id COLLATE "C" ASC LIMIT $2"#
        );
        assert_eq!(
            full.sql(Some("doc-1")),
            r#"SELECT d.id, d.body FROM public.documents d WHERE d.dataset_id = $1 AND d.id > $3::text COLLATE "C" ORDER BY d.id COLLATE "C" ASC LIMIT $2"#
        );

        let public_one_type = ExportPlan::build(
            7,
            &ReadAccess::PublicRootIds,
            Some(&["article".to_owned()]),
            11,
        );
        assert!(public_one_type.grant_exact());
        assert_eq!(
            public_one_type.sql(Some("art-1")),
            r#"SELECT d.id, d.body FROM public.documents d WHERE d.dataset_id = $1 AND d.type = $2::text AND (strpos(d.id, '.') = 0) AND d.id > $4::text COLLATE "C" ORDER BY d.id COLLATE "C" ASC LIMIT $3"#
        );

        let multi_type = ExportPlan::build(
            7,
            &ReadAccess::All,
            Some(&["article".to_owned(), "author".to_owned()]),
            11,
        );
        assert_eq!(
            multi_type.sql(None),
            r#"SELECT d.id, d.body FROM public.documents d WHERE d.dataset_id = $1 AND d.type = ANY($2::text[]) ORDER BY d.id COLLATE "C" ASC LIMIT $3"#
        );
    }

    #[test]
    fn marks_residual_grant_as_non_exact_while_keeping_pushdown() {
        let query = Arc::new(parse(r#"_type == "post" && "open" in tags"#).unwrap());
        let grant = ReadGrant::from_compiled(
            Some(Constraint::TypeIn(vec![Arc::from("post")])),
            false,
            vec![(r#"_type == "post" && "open" in tags"#.into(), query)],
            liberty_groq::Caller::default(),
        );
        let built = ExportPlan::build(3, &ReadAccess::Granted(grant), None, 51);
        assert!(!built.grant_exact());
        assert!(
            built.sql(None).contains("AND (d.type = $2::text)"),
            "{}",
            built.sql(None)
        );
        assert!(
            built
                .sql(Some("post-9"))
                .contains(r#"AND d.id > $4::text COLLATE "C""#),
            "{}",
            built.sql(Some("post-9"))
        );
    }

    #[test]
    fn page_query_reuses_prebuilt_plan_without_rebuilding_sql_or_pushdown() {
        let query = Arc::new(parse(r#"_type in ["post", "article"] && "open" in tags"#).unwrap());
        let grant = ReadGrant::from_compiled(
            Some(Constraint::TypeIn(vec![
                Arc::from("post"),
                Arc::from("article"),
            ])),
            false,
            vec![(
                r#"_type in ["post", "article"] && "open" in tags"#.into(),
                query,
            )],
            liberty_groq::Caller::default(),
        );
        let access = ReadAccess::Granted(grant);
        let types = vec!["post".to_owned(), "article".to_owned()];
        let cursors: Vec<String> = (0..500).map(|i| format!("doc-{i:06}")).collect();

        let rebuild_info = allocation_counter::measure(|| {
            for (i, cursor) in cursors.iter().enumerate() {
                let after = (i > 0).then_some(cursor.as_str());
                let plan = ExportPlan::build(7, &access, Some(&types), 501);
                let _q = std::hint::black_box(plan.page_query(after));
            }
        });

        let reuse_info = allocation_counter::measure(|| {
            let plan = ExportPlan::build(7, &access, Some(&types), 501);
            for (i, cursor) in cursors.iter().enumerate() {
                let after = (i > 0).then_some(cursor.as_str());
                let _q = std::hint::black_box(plan.page_query(after));
            }
        });

        // Selecting SQL text on subsequent pages allocates nothing.
        let plan = ExportPlan::build(7, &access, Some(&types), 501);
        let sql_select_info = allocation_counter::measure(|| {
            for cursor in &cursors {
                let _s = std::hint::black_box(plan.sql(Some(cursor.as_str())));
            }
        });
        assert_eq!(sql_select_info.count_total, 0);
        assert!(
            reuse_info.count_total * 3 < rebuild_info.count_total,
            "expected >3x fewer total allocations across 500 pages: reuse={} rebuild={}",
            reuse_info.count_total,
            rebuild_info.count_total
        );
    }
}
