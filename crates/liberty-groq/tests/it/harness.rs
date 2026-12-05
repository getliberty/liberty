//! The one way these tests parse and evaluate a query: a [`Run`] holds the
//! parse options and the evaluation context (at the epoch, default limits,
//! no parameters), each test changes only what it is about. New tests use
//! it instead of a private `run`/`eval`.

use std::sync::Arc;

use liberty_core::QueryLimits;
use liberty_groq::{
    DateTime, Deadline, DocumentSource, Error, EvalContext, GroqVersion, Indexing, MemorySource,
    Mode, ParseOptions, Query, Sharing, ValidationKind, Value, evaluate, parse_in, parse_with,
};
use serde_json::Value as Json;

/// Parse options plus evaluation context.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub(crate) options: ParseOptions,
    pub(crate) cx: EvalContext,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            options: ParseOptions::default(),
            cx: EvalContext::new(DateTime::EPOCH),
        }
    }
}

impl Run {
    /// `$name` for each member of `params`, a JSON object.
    pub(crate) fn params(mut self, params: Json) -> Self {
        let Json::Object(params) = params else {
            panic!("params must be an object, got {params}");
        };
        self.cx.params = params;
        self
    }

    /// `$name` bound to `value`, beside the other parameters.
    pub(crate) fn param(mut self, name: &str, value: Json) -> Self {
        self.cx.params.insert(name.into(), value);
        self
    }

    pub(crate) fn limits(mut self, limits: QueryLimits) -> Self {
        self.cx.limits = limits;
        self
    }

    pub(crate) fn deadline(mut self, deadline: impl Deadline + 'static) -> Self {
        self.cx.deadline = Some(Arc::new(deadline));
        self
    }

    pub(crate) fn sharing(mut self, sharing: Sharing) -> Self {
        self.options.sharing = sharing;
        self
    }

    pub(crate) fn indexing(mut self, indexing: Indexing) -> Self {
        self.options.indexing = indexing;
        self
    }

    pub(crate) fn version(mut self, version: GroqVersion) -> Self {
        self.options.version = version;
        self
    }

    pub(crate) fn mode(mut self, mode: Mode) -> Self {
        self.options.mode = mode;
        self
    }

    pub(crate) fn parse(&self, query: &str) -> Result<Query, Error> {
        parse_with(query, &self.options)
    }

    /// Parses `query` folding its constants under this run's limits and
    /// deadline (`parse_in`), as a request does.
    pub(crate) fn compile(&self, query: &str) -> Result<Query, Error> {
        parse_in(query, &self.options, &self.cx)
    }

    /// Evaluates an already parsed `query` (to measure evaluation alone).
    pub(crate) fn evaluate<S: DocumentSource + ?Sized>(
        &self,
        query: &Query,
        source: &S,
    ) -> Result<Value, Error> {
        evaluate(query, source, &self.cx)
    }

    /// Parses and evaluates `query`; a parse error is returned as well.
    pub(crate) fn value<S: DocumentSource + ?Sized>(
        &self,
        query: &str,
        source: &S,
    ) -> Result<Value, Error> {
        self.evaluate(&self.parse(query)?, source)
    }

    /// [`Run::value`] as JSON.
    pub(crate) fn json<S: DocumentSource + ?Sized>(
        &self,
        query: &str,
        source: &S,
    ) -> Result<Json, Error> {
        self.value(query, source).map(|value| value.to_json())
    }

    /// The JSON result; panics, naming the query, on any error.
    pub(crate) fn eval<S: DocumentSource + ?Sized>(&self, query: &str, source: &S) -> Json {
        self.json(query, source)
            .unwrap_or_else(|e| panic!("{query}: {e}"))
    }

    /// The outcome as text, comparable across runs ([`describe`]).
    pub(crate) fn outcome<S: DocumentSource + ?Sized>(&self, query: &str, source: &S) -> String {
        match self.parse(query) {
            Err(error) => format!("parse error: {error:?}"),
            Ok(parsed) => describe(self.evaluate(&parsed, source)),
        }
    }
}

/// An evaluation's outcome as text, comparable across runs (`Error` is not
/// `PartialEq`; its debug form names the variant and its data).
pub(crate) fn describe(outcome: Result<Value, Error>) -> String {
    match outcome {
        Ok(value) => value.to_json().to_string(),
        Err(error) => format!("error: {error:?}"),
    }
}

/// `query` over no documents with the defaults.
pub(crate) fn eval(query: &str) -> Json {
    eval_in(query, &MemorySource::default())
}

/// `query` over `source` with the defaults.
pub(crate) fn eval_in(query: &str, source: &MemorySource) -> Json {
    Run::default().eval(query, source)
}

/// Asserts each `(query, expected)` pair over no documents.
pub(crate) fn check(cases: &[(&str, Json)]) {
    for (query, expected) in cases {
        assert_eq!(&eval(query), expected, "{query}");
    }
}

/// A source holding `documents`, a JSON array.
pub(crate) fn source(documents: Json) -> MemorySource {
    let Json::Array(documents) = documents else {
        panic!("documents must be an array, got {documents}");
    };
    MemorySource::new(documents.into_iter().map(Value::from).collect())
}

/// The validation error parsing `query` reports, and where.
pub(crate) fn rejected(query: &str) -> (ValidationKind, std::ops::Range<usize>) {
    match Run::default().parse(query) {
        Err(Error::Validation { kind, span }) => (kind, span),
        other => panic!("{query}: expected a validation error, got {other:?}"),
    }
}
