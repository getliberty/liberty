//! The candidate view of a perspective and read access: which rows, which
//! presented-id column (task R2).
//!
//! SQL selects rows only; [`present`](crate::perspective::present) shapes
//! them. The view's SQL mirrors the Rust overlay
//! ([`overlay`](crate::perspective::overlay)), property-tested against it:
//!
//! - visibility first: `PublicRootIds` keeps ids without `.`;
//! - `raw` keeps every row, `published` the rows with `variant = ''`;
//! - an overlay keeps a candidate (a row of a variant it reads) iff no row
//!   of a better-ranked variant of the same base id exists (one primary-key
//!   probe per better variant), and drops a winner whose
//!   `_system.delete` is `true`.
//!
//! Known limitation of the fallback around this SQL: one evaluation shares
//! one savepoint, and a pushed statement that fails is undone with
//! `ROLLBACK TO SAVEPOINT`, which also closes every cursor declared since.
//! A nested scan (`*[_id in *[…]._ref]`, a `->` per outer row) whose pushed
//! statement fails while an outer scan's cursor is open therefore makes the
//! outer scan fail on its next page: the query errors, it never returns
//! wrong or missing rows (test
//! `failing_pushed_sql_falls_back_and_closes_open_cursors`). A savepoint
//! per pushed statement would keep the outer cursor, at one more round
//! trip per scan; that waits for a real failing case.

use liberty_core::Perspective;
use liberty_groq::{AttrPath, Key};

use super::grant::push_access;
use super::ident::{json_path, timestamp_operand};
use super::planner::{Bind, Binds};
use crate::documents::ReadAccess;
use crate::perspective::Shape;

/// Which stored rows a scan reads and how they are presented: the dataset,
/// the perspective (compiled) and the caller's read access.
#[derive(Debug, Clone)]
pub struct ScanView {
    dataset_id: i32,
    shape: Shape,
    access: ReadAccess,
}

/// A pushed operand: what a document attribute is in SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Operand {
    /// A never-`NULL` string expression whose values are ASCII by
    /// construction (`_id` and its columns: the id charset is validated;
    /// `_createdAt`/`_updatedAt` in the shadow: RFC 3339, written by the
    /// server, which only the seed path enforces today: audit row
    /// `store/system-timestamps-ascii`). Byte order is GROQ string order
    /// there, so it compares and orders as is (`COLLATE "C"`,
    /// index-friendly).
    Ascii(String),
    /// A never-`NULL` string expression of any text (the `type` and `rev`
    /// columns, which the writer sets to `_type` and `_rev`):
    /// ordered in GROQ string order through
    /// [`utf16_order`](super::order::utf16_order); equality as is.
    Text(String),
    /// A `jsonb` expression, `NULL` when the attribute is missing.
    Json(String),
}

/// How a row is spelled in SQL: its column qualifier, its `jsonb`
/// document and its `jsonb` shadow (`documents.idx`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Row {
    pub(crate) qualifier: &'static str,
    pub(crate) doc: &'static str,
    pub(crate) shadow: &'static str,
}

/// The candidate row `d` of a scan (its virtual `doc` column).
pub(crate) const CANDIDATE: Row = Row {
    qualifier: "d.",
    doc: "d.doc",
    shadow: "d.idx",
};

/// A better-ranked overlay peer `x` inside `NOT EXISTS`.
pub(crate) const OVERLAY_PEER: Row = Row {
    qualifier: "x.",
    doc: "x.doc",
    shadow: "x.idx",
};

/// A row alias paired with its [`Shape`] for [`constraint_sql`](super::constraint_sql).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowTarget<'a> {
    shape: &'a Shape,
    row: Row,
}

static RAW_SHAPE: Shape = Shape::Raw;

impl<'a> RowTarget<'a> {
    pub(crate) fn candidate(view: &'a ScanView) -> Self {
        Self {
            shape: &view.shape,
            row: CANDIDATE,
        }
    }

    pub(crate) fn raw(row: Row) -> Self {
        Self {
            shape: &RAW_SHAPE,
            row,
        }
    }

    pub(crate) fn type_column(&self) -> String {
        format!("{}type", self.row.qualifier)
    }

    /// The stored JSON text.
    pub(crate) fn body(&self) -> String {
        format!("{}body", self.row.qualifier)
    }

    pub(crate) fn presented_id(&self) -> String {
        let col = match self.shape {
            Shape::Raw | Shape::Published => "id",
            Shape::Overlay(_) => "base_id",
        };
        format!("{}{col}", self.row.qualifier)
    }

    pub(crate) fn operand(&self, path: &AttrPath) -> Option<Operand> {
        operand(self.shape, self.row, path.keys())
    }
}

/// Result of compiling [`ScanView::candidates`]: the `FROM … WHERE …` clause
/// plus whether grant filtering and overlay resolution are exact in SQL.
#[derive(Debug, Clone)]
pub(crate) struct Candidates {
    pub(crate) sql: String,
    pub(crate) grant_exact: bool,
    pub(crate) rust_overlay: bool,
}

/// A row as an index expression sees it: index expressions cannot name the
/// virtual `doc`, so they spell it `(body::jsonb)`, which PostgreSQL
/// matches to `d.doc` (it expands virtual columns before index matching).
pub(crate) const INDEXED: Row = Row {
    qualifier: "",
    doc: "(body::jsonb)",
    shadow: "idx",
};

impl ScanView {
    /// The view of dataset `dataset_id` (`datasets.dataset_id`) under
    /// `perspective` for a caller with `access`.
    pub fn new(dataset_id: i32, perspective: &Perspective, access: ReadAccess) -> Self {
        Self {
            dataset_id,
            shape: Shape::of(perspective),
            access,
        }
    }

    pub(crate) fn dataset_id(&self) -> i32 {
        self.dataset_id
    }

    pub(crate) fn shape(&self) -> &Shape {
        &self.shape
    }

    pub(crate) fn access(&self) -> &ReadAccess {
        &self.access
    }

    /// Whether the caller may read no document at all (no SQL needed).
    pub(crate) fn sees_nothing(&self) -> bool {
        self.access.allows_nothing()
    }

    /// The column holding the presented `_id` of the candidate row.
    pub(crate) fn presented_id(&self) -> &'static str {
        match self.shape {
            Shape::Raw | Shape::Published => "d.id",
            Shape::Overlay(_) => "d.base_id",
        }
    }

    /// Scan order: ascending presented `_id`, byte order (the column is
    /// `COLLATE "C"`).
    pub(crate) fn scan_order(&self) -> String {
        self.presented_id().to_owned()
    }

    /// `FROM documents d WHERE …`: the visible winners of this view, together
    /// with whether SQL enforced the grant and overlay exactly.
    pub(crate) fn candidates(&self, binds: &mut Binds) -> Candidates {
        let dataset = binds.push(Bind::Int(self.dataset_id));
        let mut sql = format!("FROM documents d WHERE d.dataset_id = {dataset}::int4");
        let d_grant = push_access(&self.access, CANDIDATE, binds);
        if let Some(pred) = &d_grant.sql {
            sql.push_str(" AND ");
            sql.push_str(pred);
        }
        let mut rust_overlay = false;
        match &self.shape {
            Shape::Raw => {}
            Shape::Published => sql.push_str(" AND d.variant = ''"),
            Shape::Overlay(ranks) => {
                let variants = binds.push(Bind::TextArray(ranks.variant_names()));
                if d_grant.exact {
                    let prefixes = binds.push(Bind::TextArray(ranks.id_prefixes()));
                    // Only a better-ranked variant the caller can read hides
                    // the candidate.
                    let x_grant = push_access(&self.access, OVERLAY_PEER, binds);
                    let hidden = x_grant
                        .sql
                        .map_or_else(String::new, |pred| format!(" AND {pred}"));
                    let winners = format!(
                        " AND d.variant = ANY({variants}::text[]) \
                         AND NOT EXISTS (SELECT 1 FROM documents x \
                         WHERE x.dataset_id = d.dataset_id AND x.id = ANY(ARRAY(\
                         SELECT p || d.base_id FROM unnest(({prefixes}::text[])\
                         [1:array_position({variants}::text[], d.variant) - 1]) AS p)){hidden} OFFSET 0) \
                         AND (d.idx -> '_system' -> 'delete') IS DISTINCT FROM 'true'::jsonb"
                    );
                    sql.push_str(&winners);
                } else {
                    // Residual grant filter cannot run inside NOT EXISTS; load
                    // candidate variants and resolve overlay in Rust after
                    // `ReadAccess::allows_doc`.
                    sql.push_str(" AND d.variant = ANY(");
                    sql.push_str(&variants);
                    sql.push_str("::text[])");
                    rust_overlay = true;
                }
            }
        }
        Candidates {
            sql,
            grant_exact: d_grant.exact,
            rust_overlay,
        }
    }

    /// `SELECT d.id, d.body::text …` of the presented ids `ids` (any
    /// order; `get` restores the request order), plus whether the caller must
    /// resolve overlay winners in Rust after [`ReadAccess::allows_doc`].
    pub(crate) fn lookup_sql(&self, ids: Vec<String>, binds: &mut Binds) -> (String, bool) {
        let candidates = self.candidates(binds);
        let ids = binds.push(Bind::TextArray(ids));
        let sql = format!(
            "SELECT d.id, d.body::text {} AND {} = ANY({ids}::text[])",
            candidates.sql,
            self.presented_id()
        );
        (sql, candidates.rust_overlay)
    }

    /// `path` of the candidate row as a pushed operand, or `None` when it
    /// cannot be pushed.
    pub(crate) fn operand(&self, path: &AttrPath) -> Option<Operand> {
        operand(&self.shape, CANDIDATE, path.keys())
    }
}

/// The attribute at `keys` of `row` under `shape`, or `None` when it cannot
/// be pushed (a key that is not an identifier, or a path below an attribute
/// the overlay rewrites).
pub(crate) fn operand(shape: &Shape, row: Row, keys: &[Key]) -> Option<Operand> {
    let overlay = matches!(shape, Shape::Overlay(_));
    let column = |name: &str| format!("{}{name}", row.qualifier);
    match keys {
        [key] => match key.as_str() {
            "_id" if overlay => Some(Operand::Ascii(column("base_id"))),
            "_id" => Some(Operand::Ascii(column("id"))),
            "_originalId" if overlay => Some(Operand::Ascii(column("id"))),
            "_type" => Some(Operand::Text(column("type"))),
            "_rev" => Some(Operand::Text(column("rev"))),
            other => timestamp_operand(row.shadow, other)
                .or_else(|| json_path(row.doc, keys).map(Operand::Json)),
        },
        [first, ..] if overlay && matches!(first.as_str(), "_id" | "_originalId") => None,
        _ => json_path(row.doc, keys).map(Operand::Json),
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::Perspective;
    use liberty_groq::{AttrPath, Key};

    use super::{Operand, ScanView};
    use crate::documents::{ReadAccess, ReadGrant};
    use crate::pushdown::planner::Binds;

    fn view(perspective: &str, access: ReadAccess) -> ScanView {
        ScanView::new(7, &perspective.parse::<Perspective>().unwrap(), access)
    }

    fn path(keys: &[&str]) -> AttrPath {
        AttrPath::new(keys.iter().map(|k| Key::from(*k)).collect())
    }

    #[test]
    fn overlay_rewrites_id_operands() {
        let drafts = view("drafts", ReadAccess::All);
        assert_eq!(
            drafts.operand(&path(&["_id"])),
            Some(Operand::Ascii("d.base_id".into()))
        );
        assert_eq!(
            drafts.operand(&path(&["_originalId"])),
            Some(Operand::Ascii("d.id".into()))
        );
        assert_eq!(drafts.operand(&path(&["_originalId", "x"])), None);
        let raw = view("raw", ReadAccess::All);
        assert_eq!(
            raw.operand(&path(&["_originalId"])),
            Some(Operand::Json("(d.doc -> '_originalId')".into()))
        );
        assert_eq!(raw.operand(&path(&["a-b"])), None);
    }

    #[test]
    fn visibility_and_variants_are_bound_or_fixed() {
        let mut binds = Binds::default();
        let sql = view("published", ReadAccess::PublicRootIds)
            .candidates(&mut binds)
            .sql;
        assert_eq!(
            sql,
            "FROM documents d WHERE d.dataset_id = $1::int4 \
             AND strpos(d.id, '.') = 0 AND d.variant = ''"
        );
        let mut binds = Binds::default();
        let sql = view("rA,drafts", ReadAccess::All)
            .candidates(&mut binds)
            .sql;
        assert!(sql.contains("ANY($2::text[])"), "{sql}");
        assert_eq!(binds.len(), 3);
        assert!(view("raw", ReadAccess::Nothing).sees_nothing());
        assert!(view("raw", ReadAccess::Granted(ReadGrant::deny_all())).sees_nothing());
        assert!(!view("raw", ReadAccess::Granted(ReadGrant::allow_all())).sees_nothing());
    }

    /// The overlay's candidate filter reads only columns and the shadow:
    /// no candidate's body is parsed to decide whether it is a winner
    /// (audit `pg/overlay-system-delete-parse`).
    #[test]
    fn overlay_candidates_parse_no_body() {
        for perspective in ["drafts", "rA,drafts"] {
            let sql = view(perspective, ReadAccess::All)
                .candidates(&mut Binds::default())
                .sql;
            assert!(
                sql.contains("(d.idx -> '_system' -> 'delete') IS DISTINCT FROM 'true'::jsonb"),
                "{sql}"
            );
            assert!(!sql.contains(".doc"), "{sql}");
        }
    }
}
