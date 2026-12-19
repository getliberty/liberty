//! The requests of each workload: the GROQ text, the parameters drawn
//! from the generated data, and the store plan the evaluator will issue.

use std::sync::Arc;

use anyhow::Result;
use liberty_core::Perspective;
use liberty_groq::{
    AttrPath, CompareOp, Constraint, Direction, Key, OrderKey, Params, Residual, Scalar,
    ScanRequest, Slice,
};
use serde_json::json;
use storage_spike::generate::{CATEGORIES, Layout, NOW, Rng, ts};

use super::catalog::{Kind, Workload};

/// The Studio list: one type, newest first, 50 rows.
const STUDIO_LIST: &str = "*[_type == $t] | order(_updatedAt desc) [0...50] {_id, _type, title}";
const FILTERED_LIST: &str =
    "*[_type == \"article\" && category._ref == $cat] | order(publishedAt desc) [0...20]";
const GET_BY_ID: &str = "*[_id == $id][0]";
const BY_PRIORITY: &str =
    "*[_type == \"article\"] | order(seo.meta.priority desc) [0...20] {_id, title}";
/// "Recently edited" over the whole dataset: no index serves `_updatedAt`
/// without a type, so every row of the dataset is a candidate and, in the
/// drafts overlay, goes through the overlay's checks.
const RECENT: &str = "*[_updatedAt > $t] | order(_updatedAt desc) [0...20] {_id, _type, title}";
/// The Studio list with the title of what each row references: two `->`
/// per row, resolved by the evaluator.
const LIST_WITH_REFERENCES: &str = "*[_type == \"article\"] | order(_updatedAt desc) [0...50] \
    {_id, title, \"author\": author->name, \"category\": category->title}";
/// The keys of the Studio list projection.
const LIST_KEYS: &[&str] = &["_id", "_type", "title"];
const PRIORITY_KEYS: &[&str] = &["_id", "title"];
/// W7's page: deep in the list, so every earlier row is read and dropped
/// (at most this deep; a smaller dataset's page starts one page before the
/// end of its articles, so parity compares rows, not two empty pages).
const DEEP_OFFSET: u64 = 5_000;
/// W8 draws its cut-off up to this many days before the data's "now".
const RECENT_DAYS: u64 = 30;
/// W5 draws offsets in `0..=VARY_OFFSETS`, bounded so that the page of the
/// drawn type is never past its last document, and pages of this size.
const VARY_OFFSETS: u64 = 5_000;
const PAGE: usize = 50;
/// What the evaluator asks the store for: the `ScanRequest` of the query,
/// or a `get`. Measuring it measures the store's side of the query path;
/// parity checks that it means what the GROQ text means.
#[derive(Debug, Clone)]
pub(crate) enum Plan {
    /// `source.scan(request)`, then `project` every document (GROQ
    /// `{a, b}`: a missing key is null).
    Scan {
        request: ScanRequest,
        project: Option<&'static [&'static str]>,
    },
    /// `source.get([id])` (`*[_id == $id][0]`).
    Get(String),
    /// The evaluator over the pushed store, to include order lowering
    /// across types or reference resolution (`->`).
    Evaluator,
}

/// One request of a workload.
#[derive(Debug, Clone)]
pub(crate) enum Request {
    /// `GET /data/doc/<dataset>/<id>`.
    Doc { id: String },
    /// `GET /data/query/<dataset>?query=…&perspective=…&$name=…`, and the
    /// store request the evaluator will make for it.
    Query {
        text: String,
        perspective: Perspective,
        params: Params,
        plan: Plan,
    },
}
impl Workload {
    /// The next request, drawing from `data`; an error only when a drawn
    /// timestamp has no RFC 3339 form.
    pub(crate) fn request(&self, data: &Layout, rng: &mut Rng) -> Result<Request> {
        let query =
            |text: &str, perspective: Perspective, params: Params, plan: Plan| Request::Query {
                text: text.to_owned(),
                perspective,
                params,
                plan,
            };
        let param = |name: &str, value: serde_json::Value| {
            let mut params = Params::new();
            params.insert(name.to_owned(), value);
            params
        };
        let list = |ty: &str, from: usize| Plan::Scan {
            request: ScanRequest {
                constraints: vec![type_is(ty)],
                residual: Residual::None,
                order: vec![order("_updatedAt", Direction::Desc)],
                slice: Some(Slice {
                    start: from,
                    end: from + PAGE,
                }),
            },
            project: Some(LIST_KEYS),
        };
        Ok(match self.kind {
            Kind::DocById => Request::Doc {
                id: published_id(data, rng),
            },
            Kind::StudioListPublished => query(
                STUDIO_LIST,
                Perspective::Published,
                param("t", json!("article")),
                list("article", 0),
            ),
            Kind::StudioListDrafts => query(
                STUDIO_LIST,
                Perspective::Drafts,
                param("t", json!("article")),
                list("article", 0),
            ),
            Kind::Filtered => {
                let cat = category(data, rng);
                let plan = Plan::Scan {
                    request: ScanRequest {
                        constraints: vec![
                            type_is("article"),
                            Constraint::Compare {
                                path: path(&["category", "_ref"]),
                                op: CompareOp::Eq,
                                value: Scalar::String(Arc::from(cat.as_str())),
                            },
                        ],
                        residual: Residual::None,
                        order: vec![order("publishedAt", Direction::Desc)],
                        slice: Some(Slice { start: 0, end: 20 }),
                    },
                    project: None,
                };
                query(
                    FILTERED_LIST,
                    Perspective::Published,
                    param("cat", json!(cat)),
                    plan,
                )
            }
            Kind::GetById => {
                let id = published_id(data, rng);
                query(
                    GET_BY_ID,
                    Perspective::Published,
                    param("id", json!(id)),
                    Plan::Get(id),
                )
            }
            Kind::StudioListVaried => {
                let types = data.types();
                let ty = types[rng.below(types.len() as u64) as usize];
                let from = rng.below(last_page(data, ty).min(VARY_OFFSETS) + 1) as usize;
                let text = format!(
                    "*[_type == $t] | order(_updatedAt desc) [{from}...{}] {{_id, _type, title}}",
                    from + PAGE
                );
                query(
                    &text,
                    Perspective::Published,
                    param("t", json!(ty)),
                    list(ty, from),
                )
            }
            Kind::ByPriority => {
                let plan = Plan::Scan {
                    request: ScanRequest {
                        constraints: vec![type_is("article")],
                        residual: Residual::None,
                        order: vec![order("seo.meta.priority", Direction::Desc)],
                        slice: Some(Slice { start: 0, end: 20 }),
                    },
                    project: Some(PRIORITY_KEYS),
                };
                query(BY_PRIORITY, Perspective::Published, Params::new(), plan)
            }
            Kind::StudioListDraftsDeep => {
                let from = last_page(data, "article").min(DEEP_OFFSET) as usize;
                let text = format!(
                    "*[_type == $t] | order(_updatedAt desc) [{from}...{}] {{_id, _type, title}}",
                    from + PAGE
                );
                query(
                    &text,
                    Perspective::Drafts,
                    param("t", json!("article")),
                    list("article", from),
                )
            }
            Kind::RecentDrafts => {
                let cut = ts(NOW - (86_400 * (1 + rng.below(RECENT_DAYS))).cast_signed())?;
                query(
                    RECENT,
                    Perspective::Drafts,
                    param("t", json!(cut)),
                    Plan::Evaluator,
                )
            }
            Kind::ListWithReferences => query(
                LIST_WITH_REFERENCES,
                Perspective::Published,
                Params::new(),
                Plan::Evaluator,
            ),
        })
    }
}

fn type_is(ty: &str) -> Constraint {
    Constraint::TypeIn(vec![Arc::from(ty)])
}

fn path(keys: &[&str]) -> AttrPath {
    AttrPath::new(keys.iter().map(|key| Key::from(*key)).collect())
}

/// `order(a.b desc)`.
fn order(dotted: &str, direction: Direction) -> OrderKey {
    OrderKey {
        path: path(&dotted.split('.').collect::<Vec<_>>()),
        direction,
    }
}

/// The offset of the last full page of the published documents of `ty`.
fn last_page(data: &Layout, ty: &str) -> u64 {
    let (start, end) = data.range(ty);
    (end - start).saturating_sub(PAGE as u64)
}

/// The id of a random published document.
fn published_id(data: &Layout, rng: &mut Rng) -> String {
    data.id_at(rng.below(data.published)).0
}

/// A category id, skewed like the generator draws them (category 0 holds
/// about a tenth of the articles).
fn category(data: &Layout, rng: &mut Rng) -> String {
    data.id_of_slot((CATEGORIES as f64 * rng.unit().powi(2)) as u64)
}

/// `count` requests of `workload`, drawn before timing starts so drawing
/// never counts as latency.
pub(crate) fn draw(
    workload: &Workload,
    data: &Layout,
    seed: u64,
    count: usize,
) -> Result<Vec<Request>> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| workload.request(data, &mut rng))
        .collect()
}
