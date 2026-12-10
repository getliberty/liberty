//! [`Rule`]: a hook's rule compiled, and the [`Verdict`] it gives on one
//! [`Change`]; [`RuleError`] when its GROQ does not compile or evaluate.

use std::sync::Arc;

use liberty_core::{
    ApiVersion, DocumentClasses, DocumentId, DocumentVariant, Limits, ProjectId, QueryLimits,
};
use liberty_groq::{
    DateTime, DeltaContext, DeltaPredicate, DocumentSource, EvalContext, Mode, ParseOptions, Query,
    QueryCache, evaluate_at, parse_in,
};

use super::change::{Change, Operation, RuleSpec, Skip, Verdict};

/// A filter or projection that does not compile or evaluate.
#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    /// The filter.
    #[error("webhook filter: {0}")]
    Filter(#[source] liberty_groq::Error),
    /// The projection.
    #[error("webhook projection: {0}")]
    Projection(#[source] liberty_groq::Error),
}

/// A compiled rule: parse once, evaluate per change. `Send + Sync`, so one
/// rule serves every delivery of its hook.
#[derive(Debug)]
pub struct Rule {
    /// The bits of the operations in `rule.on`.
    on: u8,
    /// `P`, tested with the changed document as `@`.
    filter: Option<DeltaPredicate>,
    projection: Option<Arc<Query>>,
    variants: DocumentClasses,
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Rule>();
};

/// The context a rule compiles under: `limits`, the ones it is evaluated
/// under (they are part of the compiled-query cache's key), no deadline.
/// Its clock is not read.
fn rule_context(limits: QueryLimits) -> EvalContext {
    DeltaContext::new(limits).compiling()
}

/// A rule's filter and projection, each when not blank.
type Compiled<T> = (Option<T>, Option<T>);

/// The filter and the projection of `spec`, each compiled by `compile`
/// with the parse options of `api_version` under [`rule_context`] of
/// `limits`: the one way a rule compiles, kept ([`Rule::compile`]) or not
/// ([`Rule::check`]).
fn compile_parts<T>(
    spec: &RuleSpec,
    (api_version, limits): (ApiVersion, QueryLimits),
    compile: impl Fn(&str, &ParseOptions, &EvalContext) -> Result<T, liberty_groq::Error>,
) -> Result<Compiled<T>, RuleError> {
    let options = ParseOptions::for_api(Mode::Delta, api_version);
    let cx = rule_context(limits);
    let part = |text: &Option<String>| {
        text.as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(|text| compile(text, &options, &cx))
            .transpose()
    };
    Ok((
        part(&spec.filter).map_err(RuleError::Filter)?,
        part(&spec.projection).map_err(RuleError::Projection)?,
    ))
}

impl Rule {
    /// Compiles `spec` in the GROQ dialect of `api_version` under
    /// `limits` (those it is evaluated under: the process's query limits)
    /// through `queries`, kept for `project`, the hook's project (never
    /// another: the `rule` module header says why). `O(text)` for a kept
    /// text.
    pub fn compile(
        spec: &RuleSpec,
        (api_version, variants): (ApiVersion, DocumentClasses),
        queries: &QueryCache,
        project: &ProjectId,
        limits: QueryLimits,
    ) -> Result<Self, RuleError> {
        let (filter, projection) =
            compile_parts(spec, (api_version, limits), |text, options, cx| {
                queries.compile(project, text, options, cx)
            })?;
        Ok(Self {
            on: spec.on.iter().fold(0, |bits, op| bits | op.bit()),
            filter: filter.map(DeltaPredicate::Expression),
            projection,
            variants,
        })
    }

    /// Whether `spec` compiles in the GROQ dialect of `api_version`, as
    /// [`Rule::compile`] compiles it, under the default query limits (a
    /// write does not know the server's; whether a text compiles depends
    /// only on the inline limits, which are not host-sized); keeps nothing.
    pub fn check(spec: &RuleSpec, api_version: ApiVersion) -> Result<(), RuleError> {
        compile_parts(spec, (api_version, Limits::DEFAULT.query), parse_in).map(drop)
    }

    /// Whether the filter or the projection reads other documents (`*`,
    /// `->`): the [`DocumentSource`] of [`Rule::evaluate`] must then serve
    /// the dataset; otherwise an empty one does.
    pub fn reads_documents(&self) -> bool {
        let filter = self.filter.as_ref().map(DeltaPredicate::query);
        [filter, self.projection.as_ref()]
            .into_iter()
            .flatten()
            .any(|query| query.reads_documents())
    }

    /// Decides whether `change` to document `id` is delivered, and with
    /// which body. `source` serves `*` and `->` in the filter and the
    /// projection; `cx` gives the limits and deadline, `now` the time
    /// (the transaction's commit time), and the change its `before()` and
    /// `after()` ([`DeltaContext::at`]). Costs at most one evaluation of
    /// the filter and one of the projection.
    pub fn evaluate<S: DocumentSource + ?Sized>(
        &self,
        id: &DocumentId,
        change: &Change,
        source: &S,
        (cx, now): (&DeltaContext, DateTime),
    ) -> Result<Verdict, RuleError> {
        let operation = change.operation();
        if let Some(skip) = self.skips(id, operation) {
            return Ok(Verdict::Skip(skip));
        }
        let (document, before, after) = change.scope();
        let cx = cx.at(now, before, after);
        if let Some(filter) = &self.filter
            && !filter
                .test(document, source, &cx)
                .map_err(RuleError::Filter)?
        {
            return Ok(Verdict::Skip(Skip::Filter));
        }
        let body = match &self.projection {
            Some(projection) => {
                evaluate_at(projection, source, &cx, document).map_err(RuleError::Projection)?
            }
            None => document.clone(),
        };
        Ok(Verdict::Deliver { operation, body })
    }

    /// Whether `operation` on document `id` is skipped before any GROQ
    /// runs (its operation or variant): a caller may test this before it
    /// builds the [`Change`]. O(1).
    pub fn skips(&self, id: &DocumentId, operation: Operation) -> Option<Skip> {
        if self.on & operation.bit() == 0 {
            return Some(Skip::Operation);
        }
        if self.variants.admits(id) {
            return None;
        }
        Some(match id.variant() {
            DocumentVariant::Draft => Skip::Draft,
            DocumentVariant::Published | DocumentVariant::Version(_) => Skip::Version,
        })
    }
}
