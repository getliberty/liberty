//! The `DocumentSource` of one query evaluation: a dataset, a perspective
//! and a read access, read through one snapshot.
//!
//! Per scan: plan ([`PushdownPlanner`], or the unpushed plan when pushdown
//! is off) → run (one statement for a short pushed slice, else a cursor
//! read in pages) → parse and present each row lazily.
//!
//! Correctness fallbacks, each logged at `error` and recorded for
//! [`PgSource::take_explain`]: a pushed statement whose own SQL fails in the
//! database ([`Failure::Plan`]) is undone and re-run unpushed; any other
//! failure (connection, timeout, resources, scan limits) is the scan's
//! error, as is a failure of the unpushed statement, never an empty result.
//! A sliced page that fails the runtime self-check is replaced by the
//! unpushed rows; a streamed scan that breaks its plan fails
//! ([`StoreError::PlanViolated`]).

use std::sync::Arc;

use liberty_core::{AclMode, DatasetScope, EvaluationMemory, Perspective, ProjectId};
use liberty_groq::{DocumentSource, Scan, ScanRequest, SourceError, Value};
use tokio::runtime::Handle;

use super::bridge::Bridge;
use super::cursor::{CursorRows, Rows, scan_statement};
use super::scan_log::ScanLog;
use super::self_check::{self, StreamCheck};
use super::snapshot::{Row, Snapshot};
use crate::config::{PushdownMode, StoreOptions};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::perspective::parse_body;
use crate::pool::{Statement, TrackedPool};
use crate::pushdown::{
    Coverage, Fallback, PlanMode, PushdownPlanner, ScanExplain, ScanSummaries, ScanView, SqlPlan,
    guarantee,
};

/// Presented documents of one dataset under one perspective and access,
/// for one evaluation (opened by
/// [`Store::open_source`](crate::Store::open_source)).
///
/// Holds one pooled connection from its opening until it is dropped; all
/// its reads see one `REPEATABLE READ` snapshot. Must be used from a
/// blocking thread (the API evaluates in `spawn_blocking`).
#[derive(Debug)]
pub struct PgSource {
    pub(super) project: ProjectId,
    pub(super) view: ScanView,
    mode: PushdownMode,
    planner: Arc<dyn PushdownPlanner>,
    pub(super) snapshot: Snapshot,
    pub(super) explains: ScanLog,
}

impl PgSource {
    /// Opens the snapshot of `scope` on one connection of `pool`
    /// ([`Snapshot::open`]), reading at most `memory.scan` bytes, and
    /// reads it under `perspective` with the access `access_for` gives the
    /// dataset's ACL mode in that snapshot, pushing scans through `planner`.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime (its SQL runs on the current one).
    pub(crate) async fn open(
        pool: &TrackedPool,
        options: &StoreOptions,
        memory: EvaluationMemory,
        scope: &DatasetScope,
        perspective: &Perspective,
        access_for: impl FnOnce(AclMode) -> ReadAccess,
        planner: Arc<dyn PushdownPlanner>,
    ) -> Result<Self, StoreError> {
        let bridge = Bridge::new(Handle::current());
        let (snapshot, dataset) = Snapshot::open(pool, options, memory, scope, bridge).await?;
        Ok(Self::from_snapshot(
            dataset.scope.project,
            ScanView::new(dataset.id, perspective, access_for(dataset.acl_mode)),
            options.pushdown,
            planner,
            snapshot,
        ))
    }

    pub(crate) fn from_snapshot(
        project: ProjectId,
        view: ScanView,
        mode: PushdownMode,
        planner: Arc<dyn PushdownPlanner>,
        snapshot: Snapshot,
    ) -> Self {
        Self {
            project,
            view,
            mode,
            planner,
            snapshot,
            explains: ScanLog::default(),
        }
    }

    /// The same source with another planner (the extension point; tests
    /// inject wrong plans to prove the runtime self-check).
    #[must_use]
    pub fn with_planner(mut self, planner: Arc<dyn PushdownPlanner>) -> Self {
        self.planner = planner;
        self
    }

    /// This source, recording each scan for [`Self::take_explain`].
    #[must_use]
    pub fn explaining(mut self) -> Self {
        self.explains = ScanLog::recording();
        self
    }

    /// Each scan's SQL, guarantee and fallback since the last call, moved
    /// out; empty unless [`explaining`](Self::explaining) (`explain=true`).
    pub fn take_explain(&self) -> Vec<ScanExplain> {
        self.explains.take_explain()
    }

    /// Lightweight summary (`coverage`, `fallback`) of every scan executed
    /// since the last call, moved out without copying SQL text.
    pub fn take_scan_summaries(&self) -> ScanSummaries {
        self.explains.take_summaries()
    }

    /// Statements sent to the database so far, the opening batch and the
    /// dataset lookup included (each cursor page counts).
    pub fn statements(&self) -> u64 {
        self.snapshot.statements()
    }

    /// PostgreSQL's plan (`EXPLAIN`) of the statement a scan of `request`
    /// would run, in this source's snapshot, planned as `mode` says
    /// (`explain=true`; the `EXPLAIN` tests prove index use with it).
    pub fn query_plan(
        &self,
        request: &ScanRequest,
        mode: PlanMode,
    ) -> Result<Vec<String>, StoreError> {
        self.snapshot.explain(&self.plan(request), mode)
    }

    pub(super) fn plan(&self, request: &ScanRequest) -> SqlPlan {
        match self.mode {
            PushdownMode::On => self.planner.plan(request, &self.view),
            PushdownMode::Off => SqlPlan::unpushed(request, &self.view),
        }
    }

    fn scan_docs(&self, request: &ScanRequest) -> Result<Scan<'_>, StoreError> {
        if self.view.sees_nothing() {
            let coverage = if request.slice.is_some() {
                Coverage::Exact
            } else {
                Coverage::FilteredOrdered
            };
            return Ok(Scan {
                docs: Box::new(std::iter::empty()),
                guarantee: guarantee(coverage),
            });
        }
        if super::lookup::requests_system_groups(&request.constraints) {
            return self.scan_with_system_groups(request);
        }
        let (rows, plan, fallback) = self.execute_plan(request)?;
        if plan.rust_overlay {
            let docs = self.collect_overlay(rows)?;
            self.explains.record(&plan, fallback);
            return Ok(Scan {
                docs: Box::new(docs.into_iter().map(Ok)),
                guarantee: guarantee(Coverage::None),
            });
        }
        if !plan.coverage.sliced() {
            return Ok(self.lazy(rows, request, &plan, fallback));
        }
        let mut page = Vec::new();
        for row in rows {
            if let Some(doc) = self.decode(&row?)? {
                page.push(doc);
            }
        }
        if let Err(violation) = self_check::check(request, &page) {
            tracing::error!(
                planner_bug = true,
                %violation,
                db.query.summary = scan_statement(&plan, request).summary(),
                liberty.pushdown.coverage = plan.coverage.as_str(),
                liberty.pushdown.fallback = Fallback::SelfCheck.as_str(),
                "sliced page failed the self-check; re-running it unpushed"
            );
            let unpushed = SqlPlan::unpushed(request, &self.view);
            let rows = self.run(&unpushed, request)?;
            return Ok(self.lazy(rows, request, &unpushed, Some(Fallback::SelfCheck)));
        }
        self.explains.record(&plan, fallback);
        Ok(Scan {
            docs: Box::new(page.into_iter().map(Ok)),
            guarantee: guarantee(plan.coverage),
        })
    }

    /// Runs `plan` for `request`: a pushed slice no longer than a cursor's
    /// first page in one statement, anything else through a cursor (its
    /// first page read, so a failing statement fails here). A long slice
    /// (`[0...100000000]`) is read page by page too, so the scan limits
    /// stop it after at most one page past them, never after loading it.
    pub(super) fn run(
        &self,
        plan: &SqlPlan,
        request: &ScanRequest,
    ) -> Result<Rows<'_>, StoreError> {
        match scan_statement(plan, request) {
            Statement::ScanRows => self
                .snapshot
                .rows(plan)
                .map(|rows| Rows::Fetched(rows.into_iter())),
            _ => CursorRows::open(&self.snapshot, plan).map(Rows::Cursor),
        }
    }

    /// A scan that parses, presents and checks each row when the evaluator
    /// asks.
    fn lazy<'a>(
        &'a self,
        rows: Rows<'a>,
        request: &ScanRequest,
        plan: &SqlPlan,
        fallback: Option<Fallback>,
    ) -> Scan<'a> {
        self.explains.record(plan, fallback);
        let mut check = (plan.coverage != Coverage::None)
            .then(|| StreamCheck::new(request.clone(), plan.coverage));
        let statement = scan_statement(plan, request);
        Scan {
            docs: Box::new(rows.filter_map(move |row| {
                self.checked(row, check.as_mut(), statement)
                    .map_err(SourceError::new)
                    .transpose()
            })),
            guarantee: guarantee(plan.coverage),
        }
    }

    fn checked(
        &self,
        row: Result<Row, StoreError>,
        check: Option<&mut StreamCheck>,
        statement: Statement,
    ) -> Result<Option<Value>, StoreError> {
        let Some(doc) = self.decode(&row?)? else {
            return Ok(None);
        };
        if let Some(check) = check
            && let Err(violation) = check.next(&doc)
        {
            tracing::error!(
                planner_bug = true,
                %violation,
                db.query.summary = statement.summary(),
                "streamed scan broke its plan"
            );
            return Err(StoreError::PlanViolated(violation));
        }
        Ok(Some(doc))
    }

    pub(super) fn parse_allowed(&self, row: &Row) -> Result<Option<(String, Value)>, StoreError> {
        let (id, body) = row.text()?;
        let parsed = parse_body(id, body, self.snapshot.room())?;
        self.snapshot.count_parsed(parsed.bytes)?;
        if !self.view.access().allows_doc(id, &parsed.value)? {
            return Ok(None);
        }
        Ok(Some((id.to_owned(), parsed.value)))
    }

    pub(super) fn decode(&self, row: &Row) -> Result<Option<Value>, StoreError> {
        let Some((id, value)) = self.parse_allowed(row)? else {
            return Ok(None);
        };
        self.view.shape().present(&id, value).map(Some)
    }
}

impl DocumentSource for PgSource {
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        self.scan_docs(request).map_err(SourceError::new)
    }

    /// One statement per call, whatever the number of ids.
    fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        self.get_docs(ids).map_err(SourceError::new)
    }
}
