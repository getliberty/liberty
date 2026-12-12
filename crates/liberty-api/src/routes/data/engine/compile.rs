//! Compiling one query text for the data endpoints, compile once and run
//! many: the server's compiled queries ([`QueryCache`], one per process)
//! are looked up first, on the async side (a hit is `O(text)`, no blocking
//! thread); a miss compiles in the query slot under the request deadline
//! (`liberty_groq::parse_in`, its folds charged to the evaluation's
//! budget) and keeps the query for the next request.
//!
//! A kept query is shared by every caller of one project and never across
//! projects: the key is the project the query runs in, the text, the
//! parse options and the query limits. Compiling never reads parameters,
//! identity, perspective or grants, which reach the evaluation
//! (`EvalContext`) and the document source (`ReadGrant`) of each request;
//! the project partitions the cache so that no tenant can time whether
//! another ran a text (decision 2026-12-18-compiled-query-cache). A caller
//! who may read nothing in the dataset compiles for its request only
//! (`cache: None`): it never looks up or fills the project's queries, so
//! it cannot time what the project's readers ran.

use std::sync::Arc;

use liberty_core::{ApiVersion, ProjectId, QueryLimits};
use liberty_groq::{DateTime, EvalContext, Mode, ParseOptions, Query, QueryCache, parse_in};
use tracing::Instrument as _;

use super::slot::QuerySlot;
use crate::admission::RequestBudget;
use crate::error::ApiError;

/// A query text to compile: in `mode`, in the GROQ dialect the request's
/// API version is served, through the server's compiled queries (`cache`)
/// kept for `project` (the project the query runs in), or for this request
/// only (`None`).
#[derive(Clone, Copy)]
pub(crate) struct Compile<'a> {
    pub(crate) cache: Option<&'a Arc<QueryCache>>,
    pub(crate) project: &'a ProjectId,
    pub(crate) text: &'a str,
    pub(crate) mode: Mode,
    pub(crate) api: ApiVersion,
}

/// Compiled GROQ query and whether it was served from [`QueryCache`].
pub(super) struct CompiledQuery {
    pub(super) query: Arc<Query>,
    pub(super) cache_hit: bool,
}

impl Compile<'_> {
    /// The compiled query, kept or compiled in `slot` (its context's limits
    /// and the request deadline); the slot is handed back either way. A
    /// parse or validation error becomes a `queryParseError` whose
    /// `start`/`end` are UTF-16 offsets into the text. One `compile` span
    /// either way, so a request's spans do not depend on the cache.
    pub(super) async fn in_slot<H: Send + 'static>(
        self,
        budget: &RequestBudget,
        slot: QuerySlot<H>,
    ) -> Result<(Result<CompiledQuery, ApiError>, QuerySlot<H>), ApiError> {
        let options = ParseOptions::for_api(self.mode, self.api);
        let span = tracing::debug_span!("compile");
        let owned = self.text.to_owned();
        let Some(cache) = self.cache else {
            let (res, slot) = slot
                .run(budget, self.text, move |cx| {
                    parse_in(&owned, &options, cx).map(Arc::new)
                })
                .instrument(span)
                .await?;
            return Ok((
                res.map(|query| CompiledQuery {
                    query,
                    cache_hit: false,
                }),
                slot,
            ));
        };
        let kept = span.in_scope(|| cache.get(self.project, self.text, &options, slot.limits()));
        if let Some(query) = kept {
            return Ok((
                Ok(CompiledQuery {
                    query,
                    cache_hit: true,
                }),
                slot,
            ));
        }
        let cache = Arc::clone(cache);
        let project = self.project.clone();
        let (res, slot) = slot
            .run(budget, self.text, move |cx| {
                cache.compile(&project, &owned, &options, cx)
            })
            .instrument(span)
            .await?;
        Ok((
            res.map(|query| CompiledQuery {
                query,
                cache_hit: false,
            }),
            slot,
        ))
    }
}

/// The text of `compile` compiled on its own, with `limits` (a listener's
/// filter, which `liberty_listen::ListenFilter` then holds): kept, or
/// compiled under a query slot and the request deadline like an
/// evaluation. One cache lookup either way, so a listener's filter counts
/// one hit or one miss.
pub(crate) async fn compiled(
    budget: &RequestBudget,
    compile: Compile<'_>,
    limits: QueryLimits,
) -> Result<Arc<Query>, ApiError> {
    let context = EvalContext {
        limits,
        ..EvalContext::new(DateTime::EPOCH)
    };
    let slot = QuerySlot::take(budget, context).await?;
    compile
        .in_slot(budget, slot)
        .await?
        .0
        .map(|compiled| compiled.query)
}
