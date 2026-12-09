//! [`ListenFilter`]: a listener's query, compiled by its caller through
//! the process's compiled queries (`liberty_groq::QueryCache`, in
//! `Mode::Delta`, kept per project), classified for the subscription index
//! from the filter's pushdown constraints with its parameters bound, and
//! tested on one changed document at a time. Compile once, test many: a
//! text compiles once per project however many listeners send it, and
//! listeners with the same query text, parameters and dialect share one
//! filter ([`ListenFilter::key`]), unless it reads who asks
//! (`identity()`). A filter evaluates under its listener's [`Caller`]
//! (decision `2026-12-18-one-evaluation-context`).

use std::sync::Arc;

use liberty_core::{ApiVersion, QueryLimits};
use liberty_groq::{
    Caller, Constraint, DateTime, DeltaContext, DeltaPredicate, GroqVersion, MemorySource, Params,
    Query, Residual, Value,
};

use super::class::{FilterClass, classify};
use crate::error::ListenError;

/// A compiled listener filter.
#[derive(Debug)]
pub struct ListenFilter {
    /// `*[P]`, its query shared with every other user of the compiled text
    /// in its project.
    predicate: DeltaPredicate,
    /// Its caller, parameters and limits; no deadline (each test is
    /// bounded by the limits).
    cx: DeltaContext,
    test: Test,
    class: FilterClass,
    key: Arc<str>,
}

/// How a document is tested.
#[derive(Debug)]
enum Test {
    /// The constraints mean the whole filter (no residual): each is
    /// tested directly, no evaluation.
    Constraints(Vec<Constraint>),
    /// The query is evaluated over the document.
    Evaluate,
}

impl ListenFilter {
    /// The filter of `query`, `text` compiled in `Mode::Delta` in the
    /// GROQ dialect of `api` under `limits` (the caller compiles it, through
    /// the process's `QueryCache`, so that a text is compiled once per
    /// project), with `params` bound, for `caller`. Only the top-level filter selects
    /// documents (projections, order and slices are ignored); a query that reads documents other than
    /// through one `*[…]` is refused. Never compiles: one probe evaluation.
    pub fn new(
        query: Arc<Query>,
        text: &str,
        (params, caller): (Params, Caller),
        api: ApiVersion,
        limits: QueryLimits,
    ) -> Result<Self, ListenError> {
        let version = GroqVersion::for_api(api);
        let reads_caller = query.uses_identity();
        let cx = DeltaContext {
            caller,
            params,
            ..DeltaContext::new(limits)
        };
        // A filter is tested on one changed document: any other read (a
        // dereference, a nested `*`) would see that document only.
        let reads = query.document_reads();
        if reads.derefs > 0 {
            return Err(ListenError::UnsupportedFilter(
                "it dereferences (`->`) another document",
            ));
        }
        if reads.scans > 1 {
            return Err(ListenError::UnsupportedFilter(
                "it reads other documents with a nested `*[…]`",
            ));
        }
        let predicate = DeltaPredicate::Selection(query);
        let Some(request) = predicate.scan(&cx.compiling())? else {
            return Err(ListenError::UnsupportedFilter(
                "the query must select documents with exactly one `*[…]`",
            ));
        };
        let class = classify(&request.constraints, request.residual);
        let test = match request.residual {
            Residual::None => Test::Constraints(request.constraints),
            Residual::Some => Test::Evaluate,
        };
        let mut key = format!(
            "{version:?}\u{0}{text}\u{0}{}",
            serde_json::Value::Object(cx.params.clone())
        );
        if reads_caller {
            match cx.caller.identity.as_deref() {
                Some(identity) => {
                    key.push('\u{1}');
                    key.push_str(identity);
                }
                None => key.push('\u{2}'),
            }
        }
        Ok(Self {
            predicate,
            cx,
            test,
            class,
            key: key.into(),
        })
    }

    /// Equal for filters with the same text, parameters and dialect (and
    /// caller, for a filter that reads it).
    pub fn key(&self) -> &Arc<str> {
        &self.key
    }

    pub(crate) fn class(&self) -> &FilterClass {
        &self.class
    }

    /// Whether `doc` matches. `before`/`after` are the change's documents
    /// for `before()`/`after()`; `now` is the transaction's time. O(filter)
    /// for a constraint filter; an evaluation otherwise.
    pub(crate) fn matches(
        &self,
        doc: &Value,
        before: Option<&Value>,
        after: Option<&Value>,
        now: DateTime,
    ) -> Result<bool, liberty_groq::Error> {
        match &self.test {
            Test::Constraints(all) => Ok(all.iter().all(|constraint| constraint.matches(doc))),
            Test::Evaluate => {
                let cx = self.cx.at(now, before, after);
                // A selection reads the changed document alone: no others.
                self.predicate.test(doc, &*NO_OTHERS, &cx)
            }
        }
    }
}

/// The documents besides the changed one a selection reads: none, built
/// once (an empty source per test cost about 10 ns of a 470 ns test).
static NO_OTHERS: std::sync::LazyLock<MemorySource> =
    std::sync::LazyLock::new(MemorySource::default);

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, LazyLock};

    use liberty_core::{ApiVersion, Limits, ProjectId};
    use liberty_groq::{Caller, DateTime, EvalContext, Mode, ParseOptions, Query, QueryCache};

    use super::ListenFilter;
    use crate::error::ListenError;

    static QUERIES: LazyLock<QueryCache> =
        LazyLock::new(|| QueryCache::new(Limits::DEFAULT.query_cache));

    /// `text` compiled as the API compiles a listener's filter: in
    /// `Mode::Delta` in the dialect of `api`, through a `QueryCache` for
    /// project `p1`.
    pub(crate) fn compiled(text: &str, api: ApiVersion) -> Result<Arc<Query>, ListenError> {
        let options = ParseOptions::for_api(Mode::Delta, api);
        let project: ProjectId = "p1".parse().unwrap();
        let cx = EvalContext::new(DateTime::EPOCH);
        Ok(QUERIES.compile(&project, text, &options, &cx)?)
    }

    /// The filter of `text` with no parameters, in `api`'s dialect.
    pub(crate) fn filter(text: &str, api: ApiVersion) -> Result<ListenFilter, ListenError> {
        let params = serde_json::Map::new();
        ListenFilter::new(
            compiled(text, api)?,
            text,
            (params, Caller::default()),
            api,
            Limits::DEFAULT.query,
        )
    }

    fn compile(text: &str) -> Result<ListenFilter, ListenError> {
        filter(text, liberty_core::api_version!(2025, 2, 19))
    }

    #[test]
    fn listeners_of_one_text_share_its_compiled_query() {
        let api = liberty_core::api_version!(2025, 2, 19);
        let text = "*[_type == $type]";
        let query = compiled(text, api).unwrap();
        let filters: Vec<ListenFilter> = ["a", "b"]
            .into_iter()
            .map(|kind| {
                let params = serde_json::json!({ "type": kind });
                let serde_json::Value::Object(params) = params else {
                    unreachable!()
                };
                let limits = Limits::DEFAULT.query;
                let bound = (params, Caller::default());
                ListenFilter::new(Arc::clone(&query), text, bound, api, limits).unwrap()
            })
            .collect();
        assert_ne!(filters[0].key(), filters[1].key(), "other parameters");
        // The cache, this handle and both filters: no copy was compiled.
        assert_eq!(Arc::strong_count(&query), 4);
        assert!(Arc::ptr_eq(&query, &compiled(text, api).unwrap()));
    }

    #[test]
    fn a_filter_reads_only_the_changed_document() {
        for text in [
            "*[_type == 'a' && author->name == 'x']",
            "*[_id in *[_type == 'b'].ref]",
            "*[_type == 'a' && count(*[_type == 'b']) > 1]",
        ] {
            assert!(
                matches!(compile(text), Err(ListenError::UnsupportedFilter(_))),
                "{text}"
            );
        }
        assert!(compile("*[_type == 'a' && n > 1]").is_ok());
    }

    #[test]
    fn a_filter_that_reads_its_caller_is_its_callers_own() {
        let api = liberty_core::api_version!(2025, 2, 19);
        let text = "*[_type == 'a' && owner == identity()]";
        let doc = liberty_groq::Value::from(serde_json::json!({"_type": "a", "owner": "u1"}));
        let filter = |who: &str| {
            let caller = Caller {
                identity: Some(Arc::from(who)),
                sanity: None,
            };
            let bound = (serde_json::Map::new(), caller);
            ListenFilter::new(
                compiled(text, api).unwrap(),
                text,
                bound,
                api,
                Limits::DEFAULT.query,
            )
            .unwrap()
        };
        let (mine, theirs) = (filter("u1"), filter("u2"));
        assert_ne!(mine.key(), theirs.key());
        let at = DateTime::EPOCH;
        assert!(mine.matches(&doc, None, Some(&doc), at).unwrap());
        assert!(!theirs.matches(&doc, None, Some(&doc), at).unwrap());
        let shared = "*[_type == 'a']";
        let bound = |who: &str| {
            let caller = Caller {
                identity: Some(Arc::from(who)),
                sanity: None,
            };
            let query = compiled(shared, api).unwrap();
            ListenFilter::new(
                query,
                shared,
                (serde_json::Map::new(), caller),
                api,
                Limits::DEFAULT.query,
            )
            .unwrap()
        };
        assert_eq!(
            bound("u1").key(),
            bound("u2").key(),
            "no caller read: shared"
        );
    }
}
