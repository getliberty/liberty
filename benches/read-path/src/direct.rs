//! The same requests straight through the store, without HTTP.
//!
//! - [`Direct::run`]: what the store does for a request. A doc is
//!   `fetch_in`; a query is the [`Plan`] (`PgSource::scan` or `get`), which
//!   is what the evaluator asks (or the evaluator itself, for
//!   [`Plan::Evaluator`]). The dataset is resolved per request, as the API
//!   does.
//! - [`Direct::evaluate`]: a query through the evaluator (`parse` +
//!   `evaluate` in `spawn_blocking`). Used by the parity checks.

use anyhow::{Context, Result, anyhow};
use liberty_core::{DatasetScope, Limits};
use liberty_groq::{DateTime, DocumentSource, EvalContext, Value, evaluate, parse};
use liberty_store::{FetchRequest, Fetched, PushdownMode, ReadAccess, Store};
use serde_json::{Map, Value as Json};

use crate::workloads::{Plan, Request};

/// A store and the dataset it reads.
#[derive(Debug, Clone)]
pub(crate) struct Direct {
    store: Store,
    scope: DatasetScope,
}

/// What a direct run returned.
#[derive(Debug)]
pub(crate) struct Outcome {
    /// The result as JSON: the `result` of a query, the `documents` array
    /// of a doc request (what the HTTP body holds under those keys).
    pub(crate) json: Json,
}

impl Direct {
    pub(crate) fn new(store: Store, scope: DatasetScope) -> Self {
        Self { store, scope }
    }

    /// The pushdown mode of the underlying store.
    pub(crate) fn pushdown(&self) -> PushdownMode {
        self.store.options().pushdown
    }

    /// Runs `request` with administrator read access.
    pub(crate) async fn run(&self, request: &Request) -> Result<Outcome> {
        match request {
            Request::Doc { id } => self.doc(id).await,
            Request::Query {
                plan: Plan::Evaluator,
                ..
            } => self.evaluate(request).await,
            Request::Query {
                perspective, plan, ..
            } => {
                let source = self
                    .store
                    .open_source(
                        &self.scope,
                        perspective,
                        Limits::DEFAULT.query.memory,
                        |_| ReadAccess::All,
                    )
                    .await?;
                let plan = plan.clone();
                let json = tokio::task::spawn_blocking(move || read(&source, &plan))
                    .await
                    .context("a store read panicked")??;
                Ok(Outcome { json })
            }
        }
    }

    /// Runs a query's GROQ text through the evaluator (a doc request as
    /// [`run`](Self::run) does).
    pub(crate) async fn evaluate(&self, request: &Request) -> Result<Outcome> {
        let (text, perspective, params) = match request {
            Request::Doc { id } => return self.doc(id).await,
            Request::Query {
                text,
                perspective,
                params,
                ..
            } => (text, perspective, params),
        };
        let query = parse(text).with_context(|| format!("parsing {text}"))?;
        let source = self
            .store
            .open_source(
                &self.scope,
                perspective,
                Limits::DEFAULT.query.memory,
                |_| ReadAccess::All,
            )
            .await?;
        let mut context = EvalContext::new(DateTime::EPOCH);
        context.params.clone_from(params);
        let json = tokio::task::spawn_blocking(move || -> Result<Json> {
            Ok(evaluate(&query, &source, &context)?.to_json())
        })
        .await
        .context("evaluation panicked")?
        .with_context(|| format!("evaluating {text}"))?;
        Ok(Outcome { json })
    }

    async fn doc(&self, id: &str) -> Result<Outcome> {
        let request = FetchRequest {
            ids: vec![liberty_store::RequestedId::Document(
                id.parse().with_context(|| format!("document id {id}"))?,
            )],
            include_all_versions: false,
        };
        let fetched = self
            .store
            .fetch_in(&self.scope, &request, |_| ReadAccess::All)
            .await?;
        let bodies = fetched
            .iter()
            .map(|entry| match entry {
                Fetched::Found { body, .. } => Ok(body.as_json()),
                Fetched::Omitted { id, reason } => Err(anyhow!("{id} omitted: {reason:?}")),
            })
            .collect::<Result<Vec<_>>>()?;
        let json = serde_json::from_str(&format!("[{}]", bodies.join(",")))?;
        Ok(Outcome { json })
    }
}

/// The documents of `plan`, as the JSON array a list query returns (a
/// `get`: the document or null).
fn read(source: &impl DocumentSource, plan: &Plan) -> Result<Json> {
    match plan {
        Plan::Scan { request, project } => {
            let scan = source.scan(request)?;
            let mut rows = Vec::new();
            for doc in scan.docs {
                let doc = doc?.to_json();
                rows.push(match project {
                    Some(keys) => projected(&doc, keys),
                    None => doc,
                });
            }
            Ok(Json::Array(rows))
        }
        Plan::Evaluator => Err(anyhow!("an evaluator plan is evaluated, not read")),
        Plan::Get(id) => {
            let found = source.get(&[id.as_str()])?;
            Ok(found
                .into_iter()
                .next()
                .flatten()
                .map_or(Json::Null, |value: Value| value.to_json()))
        }
    }
}

/// GROQ `{a, b}` over `doc`: the listed keys in order, null when missing.
fn projected(doc: &Json, keys: &[&str]) -> Json {
    let mut out = Map::new();
    for key in keys {
        out.insert(
            (*key).to_owned(),
            doc.get(*key).cloned().unwrap_or(Json::Null),
        );
    }
    Json::Object(out)
}
