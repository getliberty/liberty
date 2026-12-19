//! The measured workloads: which ones, what each may cost and how each is
//! expected to run over HTTP.

/// What a workload asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    DocById,
    StudioListPublished,
    StudioListDrafts,
    Filtered,
    GetById,
    StudioListVaried,
    ByPriority,
    StudioListDraftsDeep,
    RecentDrafts,
    ListWithReferences,
}
/// What one request may cost, gated on the deterministic counters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget {
    /// SQL statements per request, dataset resolution included.
    pub(crate) statements: u64,
    /// Rows PostgreSQL returns to the store per request.
    pub(crate) rows: u64,
}

impl Budget {
    /// What `statements` and `rows` exceed, if anything.
    pub(crate) fn exceeded_by(&self, statements: u64, rows: u64) -> Option<String> {
        let mut over = Vec::new();
        if statements > self.statements {
            over.push(format!(
                "{statements} statements (budget {})",
                self.statements
            ));
        }
        if rows > self.rows {
            over.push(format!("{rows} rows read (budget {})", self.rows));
        }
        (!over.is_empty()).then(|| over.join(", "))
    }
}

/// One measured workload.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Workload {
    /// Short id in the report (`W2-published`).
    pub(crate) id: &'static str,
    /// What it measures, for the report.
    pub(crate) what: &'static str,
    /// The single-connection p99 budget in ms (`docs/performance.md`).
    pub(crate) target_p99_ms: Option<f64>,
    /// The shared store and HTTP counter budget.
    pub(crate) budget: Budget,
    pub(super) kind: Kind,
}

/// One dataset lookup and one scan (`BEGIN` is batched with it).
/// PostgreSQL returns the page plus the dataset row.
const fn page(rows: u64) -> Budget {
    Budget {
        statements: 2,
        rows: rows + 1,
    }
}

/// W1 to W9; the order of the report.
pub(crate) const WORKLOADS: [Workload; 10] = [
    Workload {
        id: "W1",
        what: "doc by id (`/data/doc`; the store side is `fetch_in`)",
        target_p99_ms: Some(2.0),
        budget: Budget {
            statements: 1,
            rows: 1,
        },
        kind: Kind::DocById,
    },
    Workload {
        id: "W2-published",
        what: "Studio list, published",
        target_p99_ms: Some(20.0),
        budget: page(50),
        kind: Kind::StudioListPublished,
    },
    Workload {
        id: "W2-drafts",
        what: "Studio list, drafts overlay",
        target_p99_ms: Some(20.0),
        budget: page(50),
        kind: Kind::StudioListDrafts,
    },
    Workload {
        id: "W3",
        what: "filtered list (category, newest first)",
        target_p99_ms: Some(20.0),
        budget: page(20),
        kind: Kind::Filtered,
    },
    Workload {
        id: "W4",
        what: "`*[_id == $id][0]`",
        target_p99_ms: None,
        budget: page(1),
        kind: Kind::GetById,
    },
    Workload {
        id: "W5",
        what: "Studio list, random type and offset 0-5000",
        target_p99_ms: Some(20.0),
        budget: page(50),
        kind: Kind::StudioListVaried,
    },
    Workload {
        id: "W6",
        what: "order by seo.meta.priority",
        target_p99_ms: Some(20.0),
        budget: page(20),
        kind: Kind::ByPriority,
    },
    Workload {
        id: "W7",
        what: "Studio list, drafts overlay, offset 5000 (or the last page)",
        target_p99_ms: None,
        budget: page(50),
        kind: Kind::StudioListDraftsDeep,
    },
    Workload {
        id: "W8",
        what: "recently edited, whole dataset, drafts overlay",
        target_p99_ms: None,
        budget: page(20),
        kind: Kind::RecentDrafts,
    },
    Workload {
        id: "W9",
        what: "Studio list with two references resolved per row",
        target_p99_ms: Some(20.0),
        // The page, then one lookup of every author and category it names
        // (at most 100 documents).
        budget: Budget {
            statements: 3,
            rows: 151,
        },
        kind: Kind::ListWithReferences,
    },
];

impl Workload {
    /// Whether the workload needs an expression index (W3, W6): it is also
    /// measured without them.
    pub(crate) fn uses_expression_index(&self) -> bool {
        matches!(self.kind, Kind::Filtered | Kind::ByPriority)
    }

    /// Whether the request goes through `/data/doc` (a fetch), not a query.
    pub(crate) fn is_doc(&self) -> bool {
        self.kind == Kind::DocById
    }
}
