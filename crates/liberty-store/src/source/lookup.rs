//! Point lookups (`DocumentSource::get`), Rust-side overlay resolution
//! for scans whose read grant has a residual filter (M5 Task G2a), and
//! read-path virtual `system.group` document projection (M5 Task G1/C2).

use std::collections::HashMap;
use std::sync::Arc;

use liberty_groq::{CompareOp, Constraint, Scalar, Scan, ScanRequest, Value};

use super::cursor::{Rows, scan_statement};
use super::failure::Failure;
use super::pg_source::PgSource;
use crate::access::{SYSTEM_GROUP_ID_PREFIX, SYSTEM_GROUP_TYPE, is_system_group_id};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::perspective::{overlay_with_shape, parse_body};
use crate::pool::Statement;
use crate::pushdown::{Binds, Coverage, Fallback, SqlPlan, guarantee};
use crate::sqlstate::ErrorType;

/// Whether `constraints` explicitly target `system.group` documents
/// (`_type == "system.group"`, `_id == "_.groups.*"`, or `_id in path("_.groups.*")`).
/// Unfiltered `*` scans do not match so regular queries are never polluted by
/// virtual role documents.
pub(super) fn requests_system_groups(constraints: &[Constraint]) -> bool {
    constraints.iter().any(constraint_requests_system_groups)
}

fn constraint_requests_system_groups(constraint: &Constraint) -> bool {
    match constraint {
        Constraint::TypeIn(types) => types.iter().any(|ty| ty.as_ref() == SYSTEM_GROUP_TYPE),
        Constraint::IdIn(ids) => ids.iter().any(|id| is_system_group_id(id)),
        Constraint::IdMatches(pattern) => pattern.as_str().starts_with(SYSTEM_GROUP_ID_PREFIX),
        Constraint::Compare {
            path,
            op: CompareOp::Eq,
            value: Scalar::String(text),
        } => match path.keys() {
            [only] if only.as_str() == "_type" => text.as_ref() == SYSTEM_GROUP_TYPE,
            [only] if only.as_str() == "_id" => is_system_group_id(text),
            _ => false,
        },
        Constraint::And(parts) | Constraint::Or(parts) => {
            parts.iter().any(constraint_requests_system_groups)
        }
        Constraint::Compare { .. }
        | Constraint::Defined(_)
        | Constraint::References(_)
        | Constraint::Not(_) => false,
    }
}

impl PgSource {
    /// Collects stored rows that satisfy `ReadAccess::allows_doc`, then runs
    /// the perspective overlay in Rust so ungranted drafts never hide allowed
    /// lower-ranked variants.
    pub(super) fn collect_overlay(&self, rows: Rows<'_>) -> Result<Vec<Value>, StoreError> {
        let mut stored = Vec::new();
        for row in rows {
            if let Some((_, doc)) = self.parse_allowed(&row?)? {
                stored.push(doc);
            }
        }
        overlay_with_shape(stored, self.view.shape(), &ReadAccess::All)
    }

    /// Plans `request`, executes it, and falls back once to the unpushed plan
    /// if a pushed SQL statement fails in PostgreSQL.
    pub(super) fn execute_plan(
        &self,
        request: &ScanRequest,
    ) -> Result<(Rows<'_>, SqlPlan, Option<Fallback>), StoreError> {
        let plan = self.plan(request);
        match self.run(&plan, request) {
            Ok(rows) => Ok((rows, plan, None)),
            Err(error) => {
                let unpushed = SqlPlan::unpushed(request, &self.view);
                if unpushed.sql() == plan.sql() || Failure::of(&error) != Failure::Plan {
                    return Err(error);
                }
                // The SQL holds the client's attribute names and the
                // message may quote a stored value: telemetry gets the
                // SQLSTATE and the statement's summary (`ErrorType`).
                tracing::error!(
                    error.type = %ErrorType::of_store(&error),
                    db.query.summary = scan_statement(&plan, request).summary(),
                    liberty.pushdown.coverage = plan.coverage.as_str(),
                    liberty.pushdown.fallback = Fallback::SqlError.as_str(),
                    "pushed scan failed; re-running it unpushed"
                );
                self.snapshot.restore()?;
                let rows = self.run(&unpushed, request)?;
                Ok((rows, unpushed, Some(Fallback::SqlError)))
            }
        }
    }

    /// Scans stored documents (without SQL slicing) and appends projected
    /// `system.group` documents from `public.roles` + `public.memberships` in
    /// the same snapshot, enforcing `ReadAccess::allows_doc` and returning
    /// `Coverage::None` so the evaluator applies filter, order, and slice.
    pub(super) fn scan_with_system_groups(
        &self,
        request: &ScanRequest,
    ) -> Result<Scan<'_>, StoreError> {
        let unsliced = ScanRequest {
            slice: None,
            ..request.clone()
        };
        let (rows, plan, fallback) = self.execute_plan(&unsliced)?;
        let mut docs = if plan.rust_overlay {
            self.collect_overlay(rows)?
        } else {
            let mut decoded = Vec::new();
            for row in rows {
                if let Some(doc) = self.decode(&row?)? {
                    decoded.push(doc);
                }
            }
            decoded
        };
        docs.extend(self.projected_system_groups()?);
        self.explains.record(&plan, fallback);
        Ok(Scan {
            docs: Box::new(docs.into_iter().map(Ok)),
            guarantee: guarantee(Coverage::None),
        })
    }

    /// Materializes every visible projected `_.groups.<role>` document for
    /// `self.project` in the active snapshot.
    fn projected_system_groups(&self) -> Result<Vec<Value>, StoreError> {
        // Every `_.groups.<role>` id has a dot, so anonymous (`PublicRootIds`)
        // and `Nothing` callers can never see one — skip SQL, JSON parsing,
        // and scan-memory accounting entirely.
        if matches!(
            self.view.access(),
            ReadAccess::PublicRootIds | ReadAccess::Nothing
        ) {
            return Ok(Vec::new());
        }
        let groups = self.snapshot.system_groups(&self.project)?;
        let mut out = Vec::with_capacity(groups.len());
        for group in groups {
            if !self.view.access().may_allow_id(&group.id) {
                continue;
            }
            let body = group.to_document_body()?;
            let parsed = parse_body(&group.id, body.as_json(), self.snapshot.room())?;
            self.snapshot.count_parsed(parsed.bytes)?;
            if self.view.access().allows_doc(&group.id, &parsed.value)? {
                out.push(self.view.shape().present(&group.id, parsed.value)?);
            }
        }
        Ok(out)
    }

    /// Point lookup for `DocumentSource::get` (`->` dereferences), enforcing
    /// `ReadAccess::allows_doc` before presentation.
    pub(super) fn get_docs(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, StoreError> {
        if ids.is_empty() || self.view.sees_nothing() {
            return Ok(vec![None; ids.len()]);
        }
        let mut binds = Binds::default();
        let (sql, rust_overlay) = self
            .view
            .lookup_sql(ids.iter().map(|id| (*id).to_owned()).collect(), &mut binds);
        let rows = self.snapshot.rows_of(Statement::LookupRows, &sql, &binds)?;
        let mut docs = if rust_overlay {
            self.collect_overlay(Rows::Fetched(rows.into_iter()))?
        } else {
            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                if let Some(doc) = self.decode(row)? {
                    out.push(doc);
                }
            }
            out
        };
        if ids.iter().any(|id| is_system_group_id(id)) {
            docs.extend(self.projected_system_groups()?);
        }
        let mut found: HashMap<Arc<str>, Value> = HashMap::with_capacity(docs.len());
        for doc in docs {
            let Some(Value::String(id)) = doc.as_object().and_then(|o| o.get("_id")).cloned()
            else {
                return Err(StoreError::InvalidDocument {
                    id: String::new(),
                    reason: "the presented document has no string `_id`".to_owned(),
                });
            };
            found.insert(id, doc);
        }
        Ok(ids.iter().map(|id| found.get(*id).cloned()).collect())
    }
}
