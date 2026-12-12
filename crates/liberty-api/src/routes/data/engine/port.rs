//! Compiling and evaluating one query in a query slot: the port the data
//! endpoints call (see the module header of `engine`).

use liberty_groq::{
    DocumentSource, EvalContext, EvalReport, MemorySource, SourceMap, SourceMapMode,
};
use liberty_store::{PgSource, ScanExplain, ScanSummaries};
use liberty_wire::ResultSourceMapMode;
use tracing::Instrument as _;

use super::compile::Compile;
use super::documents::{Documents, Unopened, until_deadline};
use super::encode::{
    EncodeError, EncodeOutcome, EncodedEval, bound_explain, default_encode, json_text,
    unwrap_default_encoded,
};
use super::slot::QuerySlot;
use super::source_map;
use crate::admission::RequestBudget;
use crate::admission::result_memory::{HeldJson, ResultReservation};
use crate::error::ApiError;
use crate::telemetry::query::aggregate_coverage;

/// A document source that can describe what it did (`explain` and telemetry
/// scan summaries).
pub(crate) trait ExplainedSource: DocumentSource + Send + 'static {
    /// The structured plan of every scan it recorded; empty for a source not
    /// asked to record.
    fn take_explain(&self) -> Vec<ScanExplain>;

    /// Lightweight telemetry summaries (`coverage`, `fallback`) of every scan
    /// executed during this evaluation without copying SQL text.
    fn take_scan_summaries(&self) -> ScanSummaries;
}

impl ExplainedSource for PgSource {
    fn take_explain(&self) -> Vec<ScanExplain> {
        PgSource::take_explain(self)
    }

    fn take_scan_summaries(&self) -> ScanSummaries {
        PgSource::take_scan_summaries(self)
    }
}

/// The reference source plans nothing.
impl ExplainedSource for MemorySource {
    fn take_explain(&self) -> Vec<ScanExplain> {
        Vec::new()
    }

    fn take_scan_summaries(&self) -> ScanSummaries {
        ScanSummaries::default()
    }
}

/// A finished evaluation.
#[derive(Debug)]
pub(crate) struct Evaluated {
    /// The result as serialised JSON, holding its result memory.
    pub(crate) result: HeldJson,
    /// Pre-serialised JSON bytes of `resultSourceMap`, populated only when
    /// requested. Serialised once inside `spawn_blocking` and bounded by the
    /// query slot's result limit and result memory.
    pub(crate) result_source_map: Option<Vec<u8>>,
    /// The source's structured plan, one entry per scan it recorded.
    pub(crate) explain: Vec<ScanExplain>,
    /// Evaluation steps spent, read from the evaluator's budget.
    pub(crate) report: EvalReport,
    /// Lightweight summary of every database scan executed.
    pub(crate) scans: ScanSummaries,
    /// Whether the compiled GROQ query was served from the compile cache.
    pub(crate) compile_cache_hit: bool,
}

/// Compiles the text of `compile` (or reuses its kept query: `compile`)
/// and evaluates it over `documents` with `context` (its deadline is set
/// here), in a query slot: the slot is taken first (until the request
/// deadline), the query compiled, and only a query that reads documents opens its source; one
/// that reads none, or fails to compile, only checks that the dataset
/// exists (both until the deadline too). So a parse error or `1` holds no
/// connection through its evaluation, and an unknown dataset is a 404
/// whatever the query. Compiling's folds and the evaluation share one
/// budget, and the result is serialised in the slot too (the groq value is
/// dropped as soon as its bytes exist, and serialising stops at the
/// deadline too), within the result memory reserved before the slot and
/// carried with it (`admission::result_memory`), which the result then
/// holds.
/// The four inputs to one slot-bounded GROQ evaluation.
pub(crate) struct EvalInput<'a, O, E> {
    pub(crate) budget: &'a RequestBudget,
    pub(crate) compile: Compile<'a>,
    pub(crate) documents: Documents<O, E>,
    pub(crate) context: EvalContext,
}

pub(crate) async fn evaluate<S: ExplainedSource>(
    budget: &RequestBudget,
    compile: Compile<'_>,
    documents: Documents<
        impl Future<Output = Result<S, ApiError>>,
        impl Future<Output = Result<(), ApiError>>,
    >,
    context: EvalContext,
) -> Result<Evaluated, ApiError> {
    let outcome = EvalInput {
        budget,
        compile,
        documents,
        context,
    }
    .run_encoded(None, default_encode)
    .await?;
    unwrap_default_encoded(outcome)
}

impl<S, O, E> EvalInput<'_, O, E>
where
    S: ExplainedSource,
    O: Future<Output = Result<S, ApiError>>,
    E: Future<Output = Result<(), ApiError>>,
{
    /// Evaluates this query inside one `QuerySlot` and runs `encode` directly
    /// over `&liberty_groq::Value` before dropping the value and holding the
    /// encoded bytes in `ResultMemory` (`graphql/result-json-roundtrip`).
    pub(crate) async fn run_encoded(
        self,
        source_map: Option<ResultSourceMapMode>,
        encode: impl FnOnce(
            &liberty_groq::Value,
            u64,
            Option<&dyn liberty_groq::Deadline>,
        ) -> Result<EncodeOutcome, EncodeError>
        + Send
        + 'static,
    ) -> Result<EncodedEval, ApiError> {
        let Self {
            budget,
            compile,
            documents,
            context,
        } = self;
        let slot = QuerySlot::take_with_result(budget, context)
            .instrument(tracing::debug_span!("slot_wait"))
            .await?;
        let limit = slot.result_limit();
        let (compiled, slot) = compile.in_slot(budget, slot).await?;
        let compiled = match compiled {
            Ok(compiled) => compiled,
            // An unknown dataset answers 404 before the query's own error.
            Err(error) => {
                return until_deadline(budget, documents.exists)
                    .await
                    .and(Err(error));
            }
        };
        let query = compiled.query;
        let compile_cache_hit = compiled.cache_hit;
        let source = if query.reads_documents() {
            Some(until_deadline(budget, documents.open).await?)
        } else {
            until_deadline(budget, documents.exists).await?;
            None
        };
        let (output, slot) = slot
            .run(budget, compile.text, move |cx| {
                eval_and_serialize(&query, source.as_ref(), cx, source_map, limit, encode)
            })
            .await?;
        finish_encoded(slot, output?, compile_cache_hit)
    }
}

fn finish_encoded(
    slot: QuerySlot<ResultReservation>,
    mut output: SerializedEval,
    compile_cache_hit: bool,
) -> Result<EncodedEval, ApiError> {
    match output.encoded {
        EncodedPayload::Bytes(bytes) => {
            let map_bytes = output.result_source_map.as_ref().map_or(0, Vec::len);
            let used = bytes.len().saturating_add(map_bytes);
            let explain_bytes = bound_explain(&mut output.explain, slot.result_limit(), used);
            Ok(EncodedEval::Held(Evaluated {
                result: slot.hold_with_extra(json_text(bytes)?, map_bytes + explain_bytes)?,
                result_source_map: output.result_source_map,
                explain: output.explain,
                report: output.report,
                scans: output.scans,
                compile_cache_hit,
            }))
        }
        EncodedPayload::TooLarge => Ok(EncodedEval::TooLarge {
            report: output.report,
            scans: output.scans,
        }),
        EncodedPayload::Internal(message) => Err(ApiError::internal(message)),
    }
}

enum EncodedPayload {
    Bytes(Vec<u8>),
    TooLarge,
    Internal(String),
}

struct SerializedEval {
    encoded: EncodedPayload,
    result_source_map: Option<Vec<u8>>,
    explain: Vec<ScanExplain>,
    report: EvalReport,
    scans: ScanSummaries,
}

fn eval_and_serialize<S: ExplainedSource>(
    query: &liberty_groq::Query,
    source: Option<&S>,
    cx: &EvalContext,
    source_map: Option<ResultSourceMapMode>,
    limit: u64,
    encode: impl FnOnce(
        &liberty_groq::Value,
        u64,
        Option<&dyn liberty_groq::Deadline>,
    ) -> Result<EncodeOutcome, EncodeError>,
) -> Result<SerializedEval, liberty_groq::Error> {
    let eval_span = tracing::debug_span!(
        "evaluate",
        liberty.query.steps = tracing::field::Empty,
        liberty.pushdown.coverage = tracing::field::Empty,
    );
    let ((value, map, report), scans) = eval_span.in_scope(|| {
        let eval = run_query(query, source, cx, source_map)?;
        let scans = source.map_or_else(ScanSummaries::default, S::take_scan_summaries);
        Ok::<_, liberty_groq::Error>((eval, scans))
    })?;
    eval_span.record("liberty.query.steps", report.steps);
    if let Some(coverage) = aggregate_coverage(&scans) {
        eval_span.record("liberty.pushdown.coverage", coverage);
    }
    drop(eval_span);

    let (encoded, result_source_map) =
        tracing::debug_span!("serialize").in_scope(|| {
            match encode(&value, limit, cx.deadline.as_deref()) {
                Ok(EncodeOutcome::Bytes(bytes)) => {
                    let wire_map = source_map::serialize(map, limit, bytes.len())?;
                    Ok((EncodedPayload::Bytes(bytes), wire_map))
                }
                Ok(EncodeOutcome::TooLarge) => Ok((EncodedPayload::TooLarge, None)),
                Err(EncodeError::Groq(err)) => Err(err),
                Err(EncodeError::Internal(msg)) => Ok((EncodedPayload::Internal(msg), None)),
            }
        })?;
    Ok(SerializedEval {
        encoded,
        result_source_map,
        explain: source.map_or_else(Vec::new, S::take_explain),
        report,
        scans,
    })
}

fn run_query<S: ExplainedSource>(
    query: &liberty_groq::Query,
    source: Option<&S>,
    cx: &EvalContext,
    source_map: Option<ResultSourceMapMode>,
) -> Result<(liberty_groq::Value, Option<SourceMap>, EvalReport), liberty_groq::Error> {
    match source_map {
        None => {
            let (value, report) = match source {
                Some(source) => liberty_groq::evaluate_reported(query, source, cx)?,
                None => liberty_groq::evaluate_reported(query, &Unopened, cx)?,
            };
            Ok((value, None, report))
        }
        Some(mode) => {
            let mode = match mode {
                ResultSourceMapMode::Index => SourceMapMode::Index,
                ResultSourceMapMode::WithKeyArraySelector => SourceMapMode::WithKeyArraySelector,
            };
            let (value, map, report) = match source {
                Some(source) => {
                    liberty_groq::evaluate_with_source_map_reported(query, source, cx, mode)?
                }
                None => {
                    liberty_groq::evaluate_with_source_map_reported(query, &Unopened, cx, mode)?
                }
            };
            Ok((value, Some(map), report))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use std::sync::LazyLock;

    use liberty_core::{ApiVersion, Limits, ProjectId};
    use liberty_groq::{DateTime, Mode, QueryCache, Scan, ScanRequest, SourceError, Value};
    use tokio::time::Instant;

    use super::super::compile::compiled;
    use super::*;
    use crate::admission::body_memory::{BodyMemory, BodyPool};
    use crate::admission::result_memory::ResultMemory;

    /// An in-memory source whose dataset exists.
    fn local<S>(
        source: S,
    ) -> Documents<
        impl Future<Output = Result<S, ApiError>>,
        impl Future<Output = Result<(), ApiError>>,
    > {
        Documents {
            open: std::future::ready(Ok(source)),
            exists: std::future::ready(Ok(())),
        }
    }
    use crate::error::BadRequestKind;

    /// The compiled queries of this test process.
    static CACHE: LazyLock<Arc<QueryCache>> =
        LazyLock::new(|| Arc::new(QueryCache::new(Limits::DEFAULT.query_cache)));

    /// The project these tests' queries run in.
    static PROJECT: LazyLock<ProjectId> = LazyLock::new(|| "p1".parse().unwrap());

    /// `text` in `mode` and the dialect of `api`, through [`CACHE`] for
    /// [`PROJECT`].
    fn compile(text: &str, mode: Mode, api: ApiVersion) -> Compile<'_> {
        Compile {
            cache: Some(&CACHE),
            project: &PROJECT,
            text,
            mode,
            api,
        }
    }

    fn budget(slots: usize) -> RequestBudget {
        budget_with_output(slots, Limits::DEFAULT.query.memory.output)
    }

    /// A budget of `slots` whose results may each take `output` bytes, as
    /// the router builds it from `QueryLimits::memory.output`.
    fn budget_with_output(slots: usize, output: u64) -> RequestBudget {
        RequestBudget {
            started: Instant::now(),
            deadline: Instant::now() + Duration::from_secs(5),
            timeout: Duration::from_secs(5),
            query_slots: crate::admission::AdmissionGate::new(
                crate::admission::GateKind::QuerySlot,
                slots,
            ),
            store_slots: crate::admission::store_slot::StoreSlots::new(2, usize::MAX),
            result_memory: ResultMemory::new(NonZeroUsize::new(slots).unwrap(), output),
            body_memory: BodyMemory::for_request(&BodyPool::unbounded(), None),
            peer: None,
            waiting_gate: crate::admission::WaitingGate::default(),
        }
    }

    #[tokio::test]
    async fn parse_errors_carry_utf16_offsets() {
        let text = "\"é😀\" + ]";
        match compiled(
            &budget(1),
            compile(text, Mode::Normal, ApiVersion::Experimental),
            Limits::DEFAULT.query,
        )
        .await
        {
            Err(ApiError::QueryParse { start, end, .. }) => {
                assert_eq!((start, end), (Some(8), Some(9)));
            }
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn v1_is_served_legacy_groq() {
        // A pair is a value only in legacy GROQ.
        let valid = |api| async move {
            compiled(
                &budget(1),
                compile("1 => 2", Mode::Normal, api),
                Limits::DEFAULT.query,
            )
            .await
        };
        assert!(valid(ApiVersion::V1).await.is_ok());
        let dated = ApiVersion::dated(2021, 3, 25).unwrap();
        assert!(matches!(
            valid(dated).await,
            Err(ApiError::QueryParse { .. })
        ));
    }

    /// A source whose every read fails, like a database that went away.
    struct Failing;

    impl DocumentSource for Failing {
        fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
            Err(SourceError::new("connection reset"))
        }

        fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
            Err(SourceError::new("connection reset"))
        }
    }

    impl ExplainedSource for Failing {
        fn take_explain(&self) -> Vec<ScanExplain> {
            Vec::new()
        }

        fn take_scan_summaries(&self) -> ScanSummaries {
            ScanSummaries::default()
        }
    }

    #[tokio::test]
    async fn query_source_error_is_500_not_empty() {
        let context = EvalContext::new(DateTime::EPOCH);
        let error = evaluate(
            &budget(1),
            compile("*[_type == 'a']", Mode::Normal, ApiVersion::Experimental),
            local(Failing),
            context,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), http::StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn evaluates_over_any_source() {
        let docs = vec![Value::from(serde_json::json!({"_id": "a", "_type": "t"}))];
        let context = EvalContext::new(DateTime::EPOCH);
        let text = "*[_type == 't']._id";
        let evaluated = evaluate(
            &budget(1),
            compile(text, Mode::Normal, ApiVersion::Experimental),
            local(MemorySource::new(docs)),
            context,
        )
        .await
        .unwrap();
        assert_eq!(evaluated.result.as_str(), r#"["a"]"#);
    }

    /// A text is compiled once: the first evaluation keeps its query, the
    /// next one (other parameters, same text, dialect and limits) reuses
    /// it and gets its own result.
    #[tokio::test]
    async fn a_text_is_compiled_once_and_reused() {
        let docs = || {
            local(MemorySource::new(vec![
                Value::from(serde_json::json!({"_id": "a", "_type": "t"})),
                Value::from(serde_json::json!({"_id": "b", "_type": "u"})),
            ]))
        };
        let text = "*[_type == $type]._id";
        let api = ApiVersion::Experimental;
        let with = |kind: &str| {
            let mut context = EvalContext::new(DateTime::EPOCH);
            context
                .params
                .insert("type".into(), serde_json::json!(kind));
            context
        };
        let options = liberty_groq::ParseOptions::default();
        let limits = with("t").limits;
        assert!(CACHE.get(&PROJECT, text, &options, &limits).is_none());
        let slots = budget(1);
        let first = evaluate(&slots, compile(text, Mode::Normal, api), docs(), with("t"));
        assert_eq!(first.await.unwrap().result.as_str(), r#"["a"]"#);
        let kept = CACHE.get(&PROJECT, text, &options, &limits).unwrap();
        let second = evaluate(&slots, compile(text, Mode::Normal, api), docs(), with("u"));
        assert_eq!(second.await.unwrap().result.as_str(), r#"["b"]"#);
        let again = CACHE.get(&PROJECT, text, &options, &limits).unwrap();
        assert!(
            Arc::ptr_eq(&kept, &again),
            "the second evaluation reused it"
        );
    }

    /// Kept queries are per project: a text one project ran is a miss for
    /// another, whose first evaluation compiles and keeps its own.
    #[tokio::test]
    async fn two_projects_never_share_a_kept_query() {
        let text = "*[_type == 'per-project']._id";
        let api = ApiVersion::Experimental;
        let other: ProjectId = "p2".parse().unwrap();
        let context = || EvalContext::new(DateTime::EPOCH);
        let (options, limits) = (liberty_groq::ParseOptions::default(), context().limits);
        let slots = budget(1);
        let source = || local(MemorySource::default());
        let ran = evaluate(
            &slots,
            compile(text, Mode::Normal, api),
            source(),
            context(),
        );
        assert_eq!(ran.await.unwrap().result.as_str(), "[]");
        let first = CACHE.get(&PROJECT, text, &options, &limits).unwrap();
        assert!(
            CACHE.get(&other, text, &options, &limits).is_none(),
            "the other project's first call is a miss"
        );
        let in_other = Compile {
            project: &other,
            ..compile(text, Mode::Normal, api)
        };
        let ran = evaluate(&slots, in_other, source(), context());
        assert_eq!(ran.await.unwrap().result.as_str(), "[]");
        let second = CACHE.get(&other, text, &options, &limits).unwrap();
        assert!(!Arc::ptr_eq(&first, &second), "each project keeps its own");
    }

    /// Compiling comes before opening the source, and a query that reads
    /// no documents opens none: a parse error or `1` only checks that the
    /// dataset exists (one lookup, no snapshot held through the
    /// evaluation), `count(*)` opens one (HARDEN-1 review I1).
    #[tokio::test]
    async fn only_queries_that_read_documents_open_a_source() {
        let (opened, checked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let run = |text: &'static str| {
            let (opened, checked) = (Arc::clone(&opened), Arc::clone(&checked));
            async move {
                let budget = budget(1);
                let documents = Documents {
                    open: async {
                        assert_eq!(budget.query_slots.in_use(), 1);
                        opened.fetch_add(1, Ordering::Relaxed);
                        Ok(MemorySource::default())
                    },
                    exists: async {
                        assert_eq!(budget.query_slots.in_use(), 1);
                        checked.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    },
                };
                let context = EvalContext::new(DateTime::EPOCH);
                let mode = (Mode::Normal, ApiVersion::Experimental);
                evaluate(&budget, compile(text, mode.0, mode.1), documents, context).await
            }
        };
        let counts = || {
            (
                opened.load(Ordering::Relaxed),
                checked.load(Ordering::Relaxed),
            )
        };
        let constant = run("1 + now() == now()").await.unwrap();
        assert_eq!(constant.result.as_str(), "false");
        assert!(matches!(run("*[").await, Err(ApiError::QueryParse { .. })));
        assert_eq!(counts(), (0, 2));
        assert_eq!(run("count(*)").await.unwrap().result.as_str(), "0");
        assert_eq!(counts(), (1, 2));
    }

    fn nope() -> liberty_core::DatasetScope {
        liberty_core::DatasetScope {
            project: "p".parse().unwrap(),
            dataset: "nope".parse().unwrap(),
        }
    }

    /// An unknown dataset is the dataset's 404 whatever the query: one that
    /// reads documents, one that reads none and one that does not compile.
    #[tokio::test]
    async fn an_unknown_dataset_is_404_before_the_query_runs() {
        for text in ["*", "1", "*["] {
            let documents = Documents {
                open: std::future::ready(Err::<MemorySource, _>(ApiError::DatasetNotFound(nope()))),
                exists: std::future::ready(Err(ApiError::DatasetNotFound(nope()))),
            };
            let context = EvalContext::new(DateTime::EPOCH);
            let mode = (Mode::Normal, ApiVersion::Experimental);
            let outcome = evaluate(
                &budget(1),
                compile(text, mode.0, mode.1),
                documents,
                context,
            )
            .await;
            assert_eq!(
                outcome.unwrap_err(),
                ApiError::DatasetNotFound(nope()),
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn no_free_slot_until_the_deadline_is_a_timeout() {
        let mut budget = budget(1);
        budget.deadline = Instant::now() + Duration::from_millis(20);
        let _taken = budget.query_slots.try_acquire().unwrap();
        let context = EvalContext::new(DateTime::EPOCH);
        let error = evaluate(
            &budget,
            compile("1", Mode::Normal, ApiVersion::Experimental),
            local(MemorySource::default()),
            context,
        )
        .await
        .unwrap_err();
        // A timeout (504, not retried by clients), not a 503 that would
        // send a request that already waited back into the queue.
        assert_eq!(
            error,
            ApiError::Timeout {
                duration: budget.timeout,
                gate: Some(crate::admission::GateKind::QuerySlot),
            }
        );
    }

    /// A small query that builds or returns more text than the byte budget
    /// allows (SEC-1): 400 `validationError`, never an unbounded allocation.
    #[tokio::test]
    async fn results_over_the_byte_budget_are_400() {
        let list = |item: &str| format!("[{}]", vec![item; 1_000].join(","));
        // Built during evaluation; and only on serialisation (references).
        for text in [format!("count({})", list("$p+$p")), list("$p")] {
            let mut context = EvalContext::new(DateTime::EPOCH);
            context
                .params
                .insert("p".into(), serde_json::json!("x".repeat(100_000)));
            context.limits.memory.output = 1 << 20;
            let source = MemorySource::default();
            let error = evaluate(
                &budget_with_output(1, 1 << 20),
                compile(&text, Mode::Normal, ApiVersion::Experimental),
                local(source),
                context,
            )
            .await
            .unwrap_err();
            match error {
                ApiError::BadRequest {
                    kind: BadRequestKind::Validation,
                    description,
                } => assert!(
                    description.starts_with("Query exceeds a limit: "),
                    "{description}"
                ),
                other => panic!("expected a 400, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn the_slot_is_free_again_once_the_result_is_serialised() {
        let budget = budget(1);
        let context = EvalContext::new(DateTime::EPOCH);
        let source = MemorySource::default();
        let evaluated = evaluate(
            &budget,
            compile("[1, 2]", Mode::Normal, ApiVersion::Experimental),
            local(source),
            context,
        )
        .await
        .unwrap();
        assert_eq!(evaluated.result.as_str(), "[1,2]");
        assert_eq!(budget.query_slots.in_use(), 0);
    }

    /// SEC-1: a result holds its own length of the result memory until it
    /// is dropped (its response body), and gives the rest of its share back
    /// at once.
    #[tokio::test]
    async fn a_result_holds_its_memory_until_dropped() {
        let budget = budget(1);
        let total = budget.result_memory.available();
        let context = EvalContext::new(DateTime::EPOCH);
        let source = MemorySource::default();
        let text = "[1, 2]";
        let documents = local(source);
        let mode = (Mode::Normal, ApiVersion::Experimental);
        let evaluated = evaluate(&budget, compile(text, mode.0, mode.1), documents, context).await;
        let evaluated = evaluated.unwrap();
        assert_eq!(budget.result_memory.available(), total - "[1,2]".len());
        drop(evaluated);
        assert_eq!(budget.result_memory.available(), total);
    }

    /// Fix 1: `resultSourceMap` serialized bytes count against `slot.result_limit()`
    /// and are held in `ResultMemory` until the response is dropped.
    #[tokio::test]
    async fn source_map_respects_result_limit_and_result_memory() {
        let doc = Value::from(serde_json::json!({
            "_id": "doc-1",
            "_type": "post",
            "title": "hello"
        }));
        // 1. Tight limit: `{"title":"hello"}` (17 bytes) fits alone, but combined
        // with `resultSourceMap` (~160 bytes) exceeds 80 bytes -> 400 validationError.
        let tight = budget_with_output(1, 80);
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits.memory.output = 4_096;
        let err = EvalInput {
            budget: &tight,
            compile: compile(
                r#"*[_id == "doc-1"][0]{title}"#,
                Mode::Normal,
                ApiVersion::Experimental,
            ),
            documents: local(MemorySource::new(vec![doc.clone()])),
            context: cx,
        }
        .run_encoded(
            Some(ResultSourceMapMode::WithKeyArraySelector),
            default_encode,
        )
        .await
        .and_then(unwrap_default_encoded)
        .expect_err("combined result + resultSourceMap exceeding result_limit must fail");
        assert!(
            matches!(
                err,
                ApiError::BadRequest {
                    kind: BadRequestKind::Validation,
                    ..
                }
            ),
            "got {err:?}"
        );

        // 2. Generous limit: ResultMemory accounts for result + resultSourceMap bytes
        // and releases all of them on drop.
        let roomy = budget_with_output(1, 4_096);
        let total = roomy.result_memory.available();
        let evaluated = EvalInput {
            budget: &roomy,
            compile: compile(
                r#"*[_id == "doc-1"][0]{title}"#,
                Mode::Normal,
                ApiVersion::Experimental,
            ),
            documents: local(MemorySource::new(vec![doc])),
            context: EvalContext::new(DateTime::EPOCH),
        }
        .run_encoded(
            Some(ResultSourceMapMode::WithKeyArraySelector),
            default_encode,
        )
        .await
        .and_then(unwrap_default_encoded)
        .unwrap();
        let result_len = evaluated.result.as_str().len();
        let map_len = evaluated.result_source_map.as_ref().unwrap().len();
        assert_eq!(
            roomy.result_memory.available(),
            total - (result_len + map_len)
        );
        drop(evaluated);
        assert_eq!(roomy.result_memory.available(), total);
    }

    /// A source whose scan says it started, then waits to be released.
    struct Gate {
        entered: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl DocumentSource for Gate {
        fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
            self.entered.lock().unwrap().send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            Err(SourceError::new("released"))
        }

        fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
            Err(SourceError::new("released"))
        }
    }

    impl ExplainedSource for Gate {
        fn take_explain(&self) -> Vec<ScanExplain> {
            Vec::new()
        }

        fn take_scan_summaries(&self) -> ScanSummaries {
            ScanSummaries::default()
        }
    }

    /// SEC-1: a request that goes away while its evaluation still runs in
    /// `spawn_blocking` keeps its result memory and its slot until that
    /// work ends: they move with the work, not with the request.
    #[tokio::test]
    async fn a_cancelled_request_frees_its_memory_only_when_its_work_ends() {
        let budget = budget(1);
        let total = budget.result_memory.available();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let gate = Gate {
            entered: std::sync::Mutex::new(entered),
            release: std::sync::Mutex::new(released),
        };
        let request = tokio::spawn({
            let budget = budget.clone();
            async move {
                let context = EvalContext::new(DateTime::EPOCH);
                let mode = (Mode::Normal, ApiVersion::Experimental);
                evaluate(&budget, compile("*", mode.0, mode.1), local(gate), context).await
            }
        });
        tokio::task::spawn_blocking(move || started.recv())
            .await
            .unwrap()
            .unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        let share = usize::try_from(Limits::DEFAULT.query.memory.output).unwrap();
        assert_eq!(budget.result_memory.available(), total - share);
        assert_eq!(budget.query_slots.in_use(), 1);
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while budget.result_memory.available() != total {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(budget.query_slots.in_use(), 0);
    }

    /// A query of literals whose constant folding is seconds of work (a
    /// worst-case `match`, review C1) compiles in the query slot under the
    /// request deadline: it ends in the timeout, and a cheap request on the
    /// same (single-threaded) runtime is answered while it runs.
    #[tokio::test]
    async fn compiling_never_blocks_the_async_worker() {
        let hostile = format!(
            "\"{}\" match \"*{}b\"",
            "a".repeat(200_000),
            "a".repeat(1_022)
        );
        let mut slow = budget(2);
        slow.deadline = Instant::now() + Duration::from_millis(300);
        let started = Instant::now();
        let hostile = async {
            let context = EvalContext::new(DateTime::EPOCH);
            let outcome = evaluate(
                &slow,
                compile(&hostile, Mode::Normal, ApiVersion::Experimental),
                local(MemorySource::default()),
                context,
            )
            .await;
            (outcome, started.elapsed())
        };
        let cheap = async {
            let context = EvalContext::new(DateTime::EPOCH);
            let outcome = evaluate(
                &budget(1),
                compile("1", Mode::Normal, ApiVersion::Experimental),
                local(MemorySource::default()),
                context,
            )
            .await;
            (outcome, started.elapsed())
        };
        let ((hostile, hostile_took), (cheap, cheap_took)) = tokio::join!(hostile, cheap);
        assert_eq!(
            hostile.unwrap_err(),
            ApiError::Timeout {
                duration: slow.timeout,
                gate: None,
            }
        );
        assert_eq!(cheap.unwrap().result.as_str(), "1");
        assert!(
            cheap_took < hostile_took,
            "{cheap_took:?} >= {hostile_took:?}"
        );
        assert!(hostile_took < Duration::from_secs(2), "{hostile_took:?}");
    }

    struct VerboseExplainSource {
        scans: Vec<ScanExplain>,
    }

    impl DocumentSource for VerboseExplainSource {
        fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
            Ok(Scan {
                docs: Box::new(std::iter::empty()),
                guarantee: liberty_groq::Guarantee::None,
            })
        }

        fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
            Ok(vec![None; ids.len()])
        }
    }

    impl ExplainedSource for VerboseExplainSource {
        fn take_explain(&self) -> Vec<ScanExplain> {
            self.scans.clone()
        }

        fn take_scan_summaries(&self) -> ScanSummaries {
            ScanSummaries::default()
        }
    }

    #[tokio::test]
    async fn explain_sql_bytes_are_charged_to_result_memory_and_bounded() {
        let sql = "SELECT d.id, d.body::text FROM public.documents d WHERE d.dataset_id = $1";
        let scans = vec![
            ScanExplain {
                sql: sql.to_owned(),
                coverage: liberty_store::Coverage::Exact,
                fallback: None,
            };
            4
        ];

        // 1. Roomy budget charges result + explain SQL bytes and releases on drop.
        let roomy = budget_with_output(1, 4_096);
        let total = roomy.result_memory.available();
        let evaluated = evaluate(
            &roomy,
            compile("count(*)", Mode::Normal, ApiVersion::Experimental),
            local(VerboseExplainSource {
                scans: scans.clone(),
            }),
            EvalContext::new(DateTime::EPOCH),
        )
        .await
        .unwrap();
        let explain_len: usize = evaluated.explain.iter().map(|s| s.sql.len()).sum();
        assert_eq!(explain_len, sql.len() * 4);
        assert_eq!(
            roomy.result_memory.available(),
            total - (evaluated.result.as_str().len() + explain_len)
        );
        drop(evaluated);
        assert_eq!(roomy.result_memory.available(), total);

        // 2. Tight budget trims explain scans so combined result + explain never outgrows reservation.
        let tight = budget_with_output(1, (sql.len() * 2 + 10) as u64);
        let evaluated = evaluate(
            &tight,
            compile("count(*)", Mode::Normal, ApiVersion::Experimental),
            local(VerboseExplainSource { scans }),
            EvalContext::new(DateTime::EPOCH),
        )
        .await
        .unwrap();
        assert_eq!(evaluated.explain.len(), 2);
    }
}
