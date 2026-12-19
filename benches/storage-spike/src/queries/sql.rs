//! The GROQ queries of the brief, hand-compiled to the SQL a pushdown
//! planner would emit, and what `EXPLAIN` binds for each.

use crate::generate::Layout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Query {
    /// Studio list, published only.
    Q1,
    /// Studio list under the `drafts` perspective (draft overlays published).
    Q1b,
    /// Category filter via GIN `@>` containment + sort.
    Q2,
    /// Same, with an expression B-tree index on (category._ref, publishedAt).
    Q2x,
    /// Q2x pre-filter with order+limit pushed down, re-checked in Rust.
    Q2bLimit,
    /// Only the filter pushed down; parse, re-check, sort and slice every candidate in Rust.
    Q2bAll,
    /// Document by id.
    Q3,
    /// `title match "rust*"` via tsvector.
    Q4,
    /// Order by a nested path without an index.
    Q5,
    /// Same, with an expression index.
    Q5x,
    /// Slice + projection + `->` join with batched ref resolution.
    Q6,
}

impl Query {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Query::Q1 => "Q1 list (published)",
            Query::Q1b => "Q1b list (drafts perspective)",
            Query::Q2 => "Q2 category (GIN @>)",
            Query::Q2x => "Q2 category (expr index)",
            Query::Q2bLimit => "Q2b pre-filter+order+limit in SQL, re-check in Rust",
            Query::Q2bAll => "Q2b filter-only in SQL, re-check+sort+slice in Rust",
            Query::Q3 => "Q3 doc by id",
            Query::Q4 => "Q4 title match rust*",
            Query::Q5 => "Q5 order(seo.meta.priority) no index",
            Query::Q5x => "Q5 order(seo.meta.priority) expr index",
            Query::Q6 => "Q6 projection + author-> join",
        }
    }
}

// Ordering follows GROQ's order(): for `desc`, null/missing sorts FIRST (GROQ's total order puts
// null last ascending). `id` is the final tie-break so pages are deterministic. Every query runs
// in the `published` perspective (drafts excluded) except Q1b (drafts perspective) and Q3 (by id).
// $3 = type, $4 = offset (fixed 'article' / 0 unless `--vary`).

pub(super) const Q1: &str = "SELECT id, doc->>'title', updated_at FROM documents
 WHERE project = $1 AND dataset = $2 AND type = $3 AND id NOT LIKE 'drafts.%'
 ORDER BY updated_at DESC, id LIMIT 50 OFFSET $4";

pub(super) const Q1B: &str = "SELECT CASE WHEN d.id LIKE 'drafts.%' THEN substr(d.id, 8) ELSE d.id END, d.doc->>'title', d.updated_at
 FROM documents d
 WHERE d.project = $1 AND d.dataset = $2 AND d.type = $3
   AND (d.id LIKE 'drafts.%' OR NOT EXISTS (
        SELECT 1 FROM documents x WHERE x.project = $1 AND x.dataset = $2 AND x.id = 'drafts.' || d.id))
 ORDER BY d.updated_at DESC, d.id LIMIT 50 OFFSET $4";

pub(super) const Q2: &str = "SELECT doc::text FROM documents
 WHERE project = $1 AND dataset = $2 AND type = 'article' AND id NOT LIKE 'drafts.%'
   AND doc @> jsonb_build_object('category', jsonb_build_object('_ref', $3::text))
 ORDER BY (doc->>'publishedAt') COLLATE \"C\" DESC NULLS FIRST, id LIMIT 20";

// `->>` also matches a numeric `_ref` (5 vs "5"): a superset; the Rust re-check is exact.
pub(super) const Q2X: &str = "SELECT doc::text FROM documents
 WHERE project = $1 AND dataset = $2 AND type = 'article' AND id NOT LIKE 'drafts.%'
   AND (doc->'category'->>'_ref') = $3
 ORDER BY (doc->>'publishedAt') COLLATE \"C\" DESC NULLS FIRST, id LIMIT 20";

pub(super) const Q2_ALL: &str = "SELECT doc::text FROM documents
 WHERE project = $1 AND dataset = $2 AND type = 'article' AND id NOT LIKE 'drafts.%'
   AND (doc->'category'->>'_ref') = $3";

pub(crate) const Q2_INDEX: &str = "CREATE INDEX IF NOT EXISTS documents_cat_pub_idx ON documents
 (project, dataset, type, (doc->'category'->>'_ref'), ((doc->>'publishedAt') COLLATE \"C\") DESC NULLS FIRST, id)";

pub(super) const Q3: &str =
    "SELECT doc::text FROM documents WHERE project = $1 AND dataset = $2 AND id = $3";

pub(super) const Q4: &str = "SELECT doc::text FROM documents
 WHERE project = $1 AND dataset = $2 AND type = 'article' AND id NOT LIKE 'drafts.%'
   AND title_tsv @@ to_tsquery('simple', 'rust:*')";

// jsonb's native order is not GROQ's mixed-type total order; fine here (numbers only), the real
// planner needs a type-rank expression (see report, recommendation 3).
pub(super) const Q5: &str = "SELECT doc::text FROM documents
 WHERE project = $1 AND dataset = $2 AND type = $3 AND id NOT LIKE 'drafts.%'
 ORDER BY doc #> '{seo,meta,priority}' DESC NULLS FIRST, id LIMIT 20 OFFSET $4";

pub(crate) const Q5_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS documents_seo_priority_idx ON documents
 (project, dataset, type, (doc #> '{seo,meta,priority}') DESC NULLS FIRST, id)";

// GROQ's unordered slice gets an index-backed order (not heap order / synchronized-scan luck).
pub(super) const Q6_LIST: &str = "SELECT doc->>'title', doc->'author'->>'_ref' FROM documents
 WHERE project = $1 AND dataset = $2 AND type = $3 AND id NOT LIKE 'drafts.%'
 ORDER BY updated_at DESC, id LIMIT 20 OFFSET $4";

pub(super) const Q6_REFS: &str = "SELECT id, doc->>'name' FROM documents
 WHERE project = $1 AND dataset = $2 AND id = ANY($3)";

/// Third and further parameters for `EXPLAIN`.
pub(crate) enum ExplainArgs {
    None,
    Text(String),
    /// `$3` type `'article'`, `$4` offset 0.
    List,
}

/// The SQL behind `q` and its parameters for `EXPLAIN` (heaviest category, a real id).
pub(crate) fn explain_target(q: Query, layout: &Layout) -> (&'static str, ExplainArgs) {
    let heaviest = || ExplainArgs::Text(layout.id_of_slot(0));
    match q {
        Query::Q1 => (Q1, ExplainArgs::List),
        Query::Q1b => (Q1B, ExplainArgs::List),
        Query::Q2 => (Q2, heaviest()),
        Query::Q2x | Query::Q2bLimit => (Q2X, heaviest()),
        Query::Q2bAll => (Q2_ALL, heaviest()),
        Query::Q3 => (Q3, ExplainArgs::Text(layout.id_at(layout.total() / 2).0)),
        Query::Q4 => (Q4, ExplainArgs::None),
        Query::Q5 | Query::Q5x => (Q5, ExplainArgs::List),
        Query::Q6 => (Q6_LIST, ExplainArgs::List),
    }
}
