//! Shared setup of the plan tests (`pushdown.rs`,
//! `fallback.rs`): a realistic dataset, request builders and the
//! outcome of one scan with pushdown on, checked against pushdown off.

use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{
    AttrPath, CompareOp, Constraint, Direction, Key, OrderKey, Residual, Scalar, ScanRequest, Slice,
};
use liberty_store::{
    Coverage, Fallback, PlanMode, PushdownPlanner, ReadAccess, SortKeyIndexes, SqlPlanner,
};

use super::super::dataset::{Fixture, open, with_source};
use super::super::pushdown_props::complete;

/// Published documents in [`bulk`].
pub(crate) const DOCS: i64 = 3000;
/// Drafts in [`bulk`]: one for every tenth published document.
pub(crate) const DRAFTS: i64 = DOCS / 10;

/// `DOCS` documents over 30 types and a draft of every tenth, then
/// `ANALYZE` (so plans are realistic).
pub(crate) async fn bulk(fixture: &Fixture) {
    sqlx::query(
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         SELECT $1, p || 'doc' || g, 't' || (g % 30), 'r1', b::text, liberty_sql.shadow(b::jsonb),
           now(), now()
         FROM generate_series(1, $2) AS g, unnest(ARRAY['', 'drafts.']) AS p,
         LATERAL json_build_object('_id', p || 'doc' || g,
           '_type', 't' || (g % 30), '_rev', 'r1', '_createdAt', '2026-01-01T00:00:00Z',
           '_updatedAt', lpad(g::text, 6, '0'), 'title', 'title ' || (g * 7919 % $2),
           'n', g) b
         WHERE p = '' OR g % 10 = 0",
    )
    .bind(fixture.dataset.id)
    .bind(DOCS)
    .execute(&fixture.pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE documents")
        .execute(&fixture.pool)
        .await
        .unwrap();
}

pub(crate) fn path(keys: &[&str]) -> AttrPath {
    AttrPath::new(keys.iter().map(|k| Key::from(*k)).collect())
}

pub(crate) fn compare(keys: &[&str], op: CompareOp, value: Scalar) -> Constraint {
    Constraint::Compare {
        path: path(keys),
        op,
        value,
    }
}

pub(crate) fn string(s: &str) -> Scalar {
    Scalar::String(Arc::from(s))
}

pub(crate) fn order(key: &str, descending: bool) -> OrderKey {
    OrderKey {
        path: path(&[key]),
        direction: if descending {
            Direction::Desc
        } else {
            Direction::Asc
        },
    }
}

/// `*[_type == "t3" && …] | order(key) [0...20]`.
pub(crate) fn list(extra: Vec<Constraint>, key: OrderKey) -> ScanRequest {
    let mut constraints = vec![compare(&["_type"], CompareOp::Eq, string("t3"))];
    constraints.extend(extra);
    ScanRequest {
        constraints,
        residual: Residual::None,
        order: vec![key],
        slice: Some(Slice { start: 0, end: 20 }),
    }
}

/// What a scan of a request does with pushdown on: the explain entry, the
/// statements sent and PostgreSQL's plans of it (custom and generic).
pub(crate) struct Outcome {
    pub(crate) coverage: Coverage,
    pub(crate) sql: String,
    pub(crate) fallback: Option<Fallback>,
    pub(crate) statements: u64,
    pub(crate) plan: String,
    pub(crate) generic_plan: String,
}

/// How to scan in [`outcome`].
pub(crate) struct Case {
    pub(crate) request: ScanRequest,
    pub(crate) perspective: Perspective,
    pub(crate) planner: Option<Arc<dyn PushdownPlanner>>,
}

impl Case {
    /// `request` in the raw perspective with the real planner.
    pub(crate) fn raw(request: ScanRequest) -> Self {
        Self {
            request,
            perspective: Perspective::Raw,
            planner: None,
        }
    }
}

/// Scans `case` with pushdown on; asserts the completed result equals
/// pushdown off.
pub(crate) async fn outcome(fixture: &Fixture, case: Case) -> Outcome {
    let Case {
        request,
        perspective,
        planner,
    } = case;
    let all = ReadAccess::All;
    let reference = request.clone();
    let expected = with_source(
        &fixture.off,
        &fixture.dataset,
        &perspective,
        all.clone(),
        move |s| complete(s, &reference),
    )
    .await;
    let mut source = open(&fixture.on, &fixture.dataset, &perspective, all).await;
    if let Some(planner) = planner {
        source = source.with_planner(planner);
    }
    tokio::task::spawn_blocking(move || {
        let actual = complete(&source, &request);
        assert_eq!(actual, expected, "{request:?}");
        let statements = source.statements();
        let explain = source.take_explain().pop().expect("one scan");
        let plan = |mode| source.query_plan(&request, mode).unwrap().join("\n");
        Outcome {
            coverage: explain.coverage,
            sql: explain.sql,
            fallback: explain.fallback,
            statements,
            plan: plan(PlanMode::Custom),
            generic_plan: plan(PlanMode::Generic),
        }
    })
    .await
    .unwrap()
}

/// Whether `plan` sorts rows in full (a `Sort` node; an `Incremental
/// Sort` over presorted keys is not one).
pub(crate) fn full_sort(plan: &str) -> bool {
    plan.lines().any(|line| {
        let node = line.trim_start().trim_start_matches("->").trim_start();
        node.starts_with("Sort  (")
    })
}

/// The planner of a store whose split sort-key indexes are `indexes`.
pub(crate) fn split_planner(indexes: SortKeyIndexes) -> Arc<dyn PushdownPlanner> {
    Arc::new(SqlPlanner::new(indexes))
}

/// `plan` reads a split order's short branch through `index` in index
/// order: the scan's parent node is the Merge Append (or an Incremental
/// Sort over presorted keys), never a full `Sort`.
pub(crate) fn assert_split_order(plan: &str, index: &str) {
    let nodes: Vec<&str> = plan
        .lines()
        .enumerate()
        .filter(|(i, line)| *i == 0 || line.trim_start().starts_with("->"))
        .map(|(_, line)| line)
        .collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let scan = nodes
        .iter()
        .position(|line| line.contains(&format!(" using {index} on ")))
        .unwrap_or_else(|| panic!("no scan of {index}:\n{plan}"));
    let parent = nodes[..scan]
        .iter()
        .rev()
        .find(|line| indent(line) < indent(nodes[scan]))
        .unwrap_or_else(|| panic!("{plan}"));
    assert!(
        parent.contains("Merge Append") || parent.contains("Incremental Sort"),
        "{plan}"
    );
}
