//! The planner extension point and the SQL planner.
//!
//! A pushdown may return extra rows, which the in-memory evaluator removes,
//! but never drop a row the evaluator would keep. `ORDER BY` is pushed
//! only on an index-driven path ([`order`](super::order)), in
//! GROQ's total order with the presented id as tie-break; `LIMIT` only
//! with it, when the whole filter is exact.
//!
//! Planning is `O(size of the request)`: one pass over the constraint tree,
//! the order keys and the slice; no catalog lookups. The SQL text depends
//! only on the request's *shape* (values are binds), so sqlx's per-connection
//! statement cache serves repeated shapes.

use std::fmt;

use liberty_groq::ScanRequest;
use sqlx::Postgres;
use sqlx::postgres::PgArguments;
use sqlx::query::Query;

use super::constraint_sql::{Pushed, push_all};
use super::explain::{Coverage, has_residual};
use super::indexes::DocumentIndexes;
use super::order::{Order, index_driven, order_by, split_select};
use super::slice::limit;
use super::view::ScanView;

/// Turns a scan into SQL. [`SqlPlanner`] is the implementation; others wrap
/// or replace it (tests inject wrong plans to prove the runtime self-check).
pub trait PushdownPlanner: fmt::Debug + Send + Sync {
    /// The plan of `request` over the candidate rows of `view`. The plan's
    /// [`SqlPlan::coverage`] states what the SQL already applied.
    fn plan(&self, request: &ScanRequest, view: &ScanView) -> SqlPlan;
}

/// The SQL planner (pushdown v1, see the crate's `pushdown` module).
/// `SqlPlanner::default()` knows of no optional index.
#[derive(Debug, Clone, Default)]
pub struct SqlPlanner {
    indexes: DocumentIndexes,
}

impl SqlPlanner {
    /// A planner that filters and orders through `indexes`, split ones in
    /// two branches.
    pub fn new(indexes: impl Into<DocumentIndexes>) -> Self {
        Self {
            indexes: indexes.into(),
        }
    }
}

/// A statement selecting `(stored id, body text)` rows, its bind values and
/// what it guarantees.
#[derive(Debug, Clone)]
pub struct SqlPlan {
    sql: String,
    binds: Binds,
    /// What the SQL applied of the request.
    pub coverage: Coverage,
    /// True when the SQL skipped overlay winner resolution because a residual
    /// read grant must filter stored rows before overlay ranking in Rust.
    pub(crate) rust_overlay: bool,
}

/// One bind value; `$n` is its position in [`Binds`] plus one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Bind {
    Int(i32),
    BigInt(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    TextArray(Vec<String>),
}

/// The bind values of one statement, in `$n` order.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Binds(Vec<Bind>);

impl Binds {
    /// Adds `bind` and returns its placeholder (`$n`).
    pub(crate) fn push(&mut self, bind: Bind) -> String {
        self.0.push(bind);
        format!("${}", self.0.len())
    }

    /// How many binds there are (a mark to [`Binds::truncate`] back to).
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Drops the binds added after `mark` (their SQL was discarded).
    pub(crate) fn truncate(&mut self, mark: usize) {
        self.0.truncate(mark);
    }

    /// Binds every value to `query`, in order.
    pub(crate) fn apply<'q>(
        &'q self,
        query: Query<'q, Postgres, PgArguments>,
    ) -> Query<'q, Postgres, PgArguments> {
        self.0.iter().fold(query, |query, bind| match bind {
            Bind::Int(value) => query.bind(*value),
            Bind::BigInt(value) => query.bind(*value),
            Bind::Float(value) => query.bind(*value),
            Bind::Bool(value) => query.bind(*value),
            Bind::Text(value) => query.bind(value.as_str()),
            Bind::TextArray(values) => query.bind(values.as_slice()),
        })
    }
}

impl SqlPlan {
    /// The statement text (no values: those are binds).
    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub(crate) fn binds(&self) -> &Binds {
        &self.binds
    }

    /// Every visible row in scan order, nothing pushed: the correctness
    /// reference ([`PushdownMode::Off`](crate::PushdownMode::Off)) and the
    /// fallback of a failed or wrong pushed plan.
    pub(crate) fn unpushed(request: &ScanRequest, view: &ScanView) -> Self {
        let mut binds = Binds::default();
        let candidates = view.candidates(&mut binds);
        Self {
            sql: select(&candidates.sql, "", &view.scan_order()),
            binds,
            coverage: Coverage::of(false, !candidates.rust_overlay && request.order.is_empty()),
            rust_overlay: candidates.rust_overlay,
        }
    }
}

impl PushdownPlanner for SqlPlanner {
    fn plan(&self, request: &ScanRequest, view: &ScanView) -> SqlPlan {
        let mut binds = Binds::default();
        let candidates = view.candidates(&mut binds);
        if candidates.rust_overlay {
            return SqlPlan {
                sql: select(&candidates.sql, "", &view.scan_order()),
                binds,
                coverage: Coverage::None,
                rust_overlay: true,
            };
        }
        let from = candidates.sql;
        let (mut filter, exact) = match push_all(&request.constraints, view, &mut binds) {
            Pushed::Exact { sql, .. } => (format!(" AND ({sql})"), true),
            Pushed::Superset(Some(sql)) => (format!(" AND ({sql})"), false),
            Pushed::Superset(None) => (String::new(), false),
        };
        self.indexes
            .narrow(&mut filter, &request.constraints, view, &mut binds);
        let filtered = exact && !has_residual(request);
        let order = order_by(&request.order, view).filter(|_| {
            index_driven(
                &request.order,
                &request.constraints,
                &self.indexes.sort_keys,
            )
        });
        let ordered = order.is_some();
        let order = order.unwrap_or_else(|| Order::scan(view));
        let split = request
            .order
            .first()
            .is_some_and(|key| self.indexes.sort_keys.serve(key, &request.constraints));
        let mut sql = match &order.long_key {
            Some(operand) if split => split_select(&from, &filter, &order.terms, operand),
            _ => select(&from, &filter, &order.sql()),
        };
        // Only push `LIMIT`/`OFFSET` when SQL enforced both the query filter
        // and the read grant exactly; otherwise residual Rust grant filtering
        // could drop rows and shrink the slice.
        let sliced = match request.slice {
            Some(slice) if filtered && ordered && candidates.grant_exact => {
                limit(slice, &mut binds)
                    .map(|clause| sql.push_str(&clause))
                    .is_some()
            }
            _ => false,
        };
        let coverage = if sliced {
            Coverage::Exact
        } else {
            Coverage::of(filtered, ordered)
        };
        SqlPlan {
            sql,
            binds,
            coverage,
            rust_overlay: false,
        }
    }
}

/// `SELECT d.id, d.body::text FROM … WHERE …[ AND (filter)] ORDER BY …`.
fn select(candidates_sql: &str, filter: &str, order: &str) -> String {
    format!("SELECT d.id, d.body::text {candidates_sql}{filter} ORDER BY {order}")
}
