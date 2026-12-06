//! Server-side cursors (`DECLARE … NO SCROLL CURSOR`) read in growing
//! pages (task R2).
//!
//! Every scan except a short pushed slice reads through one: rows arrive
//! page by page as the evaluator asks, so memory holds one page plus what the
//! evaluator keeps, and a scan the evaluator stops early (a residual filter
//! before a slice, `[0]`) never sends the rest. Pages grow (50, 200, 1000,
//! then 1000 each) to keep both the first page cheap and the statement
//! count of a long scan low. Statements: 1 (`DECLARE`) + pages read.
//!
//! [`CursorRows::open`] reads the first page before returning, so a
//! statement that fails in the database fails there (where the source can
//! still fall back); a later page that fails is the scan's error.

use std::vec;

use liberty_groq::ScanRequest;

use super::snapshot::{Row, Snapshot};
use crate::error::StoreError;
use crate::pool::Statement;
use crate::pushdown::{Binds, SqlPlan};

/// Rows of the first page: also the longest pushed slice the source reads
/// in one statement instead of a cursor.
pub(crate) const FIRST_PAGE: usize = 50;

const PAGES: [usize; 3] = [FIRST_PAGE, 200, 1000];

/// The rows of a declared cursor, fetched page by page on demand.
#[derive(Debug)]
pub(crate) struct CursorRows<'a> {
    snapshot: &'a Snapshot,
    name: String,
    pages: usize,
    buffer: vec::IntoIter<Row>,
    exhausted: bool,
}

impl<'a> CursorRows<'a> {
    /// Declares a cursor over `plan` and reads its first page (two
    /// statements).
    pub(crate) fn open(snapshot: &'a Snapshot, plan: &SqlPlan) -> Result<Self, StoreError> {
        let name = snapshot.cursor_name();
        snapshot.rows_of(
            Statement::ScanDeclare,
            &format!("DECLARE {name} NO SCROLL CURSOR FOR {}", plan.sql()),
            plan.binds(),
        )?;
        let mut rows = Self {
            snapshot,
            name,
            pages: 0,
            buffer: Vec::new().into_iter(),
            exhausted: false,
        };
        rows.fetch_page()?;
        Ok(rows)
    }

    fn fetch_page(&mut self) -> Result<(), StoreError> {
        let size = PAGES[self.pages.min(PAGES.len() - 1)];
        let rows = self.snapshot.rows_of(
            Statement::ScanFetch,
            &format!("FETCH FORWARD {size} FROM {}", self.name),
            &Binds::default(),
        )?;
        self.pages += 1;
        self.exhausted = rows.len() < size;
        self.buffer = rows.into_iter();
        Ok(())
    }
}

impl Iterator for CursorRows<'_> {
    type Item = Result<Row, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(row) = self.buffer.next() {
            return Some(Ok(row));
        }
        if self.exhausted {
            return None;
        }
        if let Err(error) = self.fetch_page() {
            self.exhausted = true;
            return Some(Err(error));
        }
        self.buffer.next().map(Ok)
    }
}

/// Rows of one scan: a sliced page fetched in one statement, or read
/// through a cursor.
pub(super) enum Rows<'a> {
    Fetched(vec::IntoIter<Row>),
    Cursor(CursorRows<'a>),
}

impl Iterator for Rows<'_> {
    type Item = Result<Row, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Fetched(rows) => rows.next().map(Ok),
            Self::Cursor(rows) => rows.next(),
        }
    }
}

/// The statement that opens the scan of `plan` for `request`: a pushed
/// slice no longer than a cursor's first page in one statement, anything
/// else through a cursor. Its summary names the scan in telemetry, where
/// the SQL text may not go (it holds the client's attribute names).
pub(crate) fn scan_statement(plan: &SqlPlan, request: &ScanRequest) -> Statement {
    let short = request
        .slice
        .is_some_and(|slice| slice.end.saturating_sub(slice.start) <= FIRST_PAGE);
    if plan.coverage.sliced() && short {
        Statement::ScanRows
    } else {
        Statement::ScanDeclare
    }
}
