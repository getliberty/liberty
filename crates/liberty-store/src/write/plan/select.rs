//! Query selections of a delete or patch by query (`*[_id in $ids]`):
//! evaluated by the GROQ engine over one snapshot of the dataset
//! ([`PgSource`], perspective `raw`), with the documents the transaction
//! has touched so far laid over it, so a selection sees the mutations
//! before it (`TxnSource::select`).
//!
//! The selected documents' rows (revision and body) are read in the same
//! snapshot the selection was judged in ([`Selector::stored`]), so the
//! commit guards each with the revision the selection saw: a document
//! changed after the snapshot fails its guard (`OL001`) and the commit
//! re-plans on a fresh snapshot, never writing a document that no longer
//! matches (W4 brief §1.2).
//!
//! Snapshot semantics, deliberately: a document created after the
//! snapshot that would match is not selected (a phantom; the commit is
//! serialised as if it ran at the snapshot), and a selection that writes
//! nothing to a document (a delete of an already deleted one, which the
//! guard on its revision then refuses) re-plans like any stale write.
//! A no-op write the planner makes without a selection (`createIfNotExists`
//! of a present document, `delete` of an absent one) writes no row and is
//! guarded by nothing: its answer is true of the read step's snapshot.
//! Selections evaluate with the caller's [`ReadAccess`] (M5 Task G2b), so
//! ungranted documents are never selected, patched, or deleted by query.
//! - `overlay`: the transaction's documents over the selection snapshot.

mod overlay;

use liberty_core::{DocumentId, Limits};
use liberty_groq::{
    Caller, DateTime, EvalContext, GroqVersion, Params, ParseOptions, Value as GroqValue,
};
use liberty_mutate::TxnView;
use liberty_value::{Object, Value};

use self::overlay::Overlay;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::source::PgSource;
use crate::write::{CommitError, InvalidWrite};

/// The selections of one transaction: its snapshot source, clock, caller
/// and read visibility.
pub(crate) struct Selector {
    pub(super) source: PgSource,
    now: DateTime,
    /// The author and dataset (`identity()`, `sanity::*`).
    caller: Caller,
    /// The GROQ dialect of the request's API version.
    groq: GroqVersion,
    /// Read visibility enforced on both base snapshot rows and same-transaction
    /// touched documents in [`Overlay`].
    access: ReadAccess,
}

/// Why a selection failed: the client's query, or the store.
#[derive(Debug)]
pub(crate) enum SelectFault {
    /// The query does not parse, validate or evaluate (parameters
    /// included); a source failure inside the evaluation is in here too
    /// and keeps its own status (`liberty_groq::Error::Source`).
    Query(liberty_groq::Error),
    /// Converting a value for the engine failed: a bug.
    Store(StoreError),
    /// The selected documents pass the commit's byte budget.
    TooLarge(InvalidWrite),
}

impl SelectFault {
    /// The commit's answer to a fault no query of the request caused: a
    /// query fault here is a selection run for a request that has none.
    pub(crate) fn into_commit_error(self) -> CommitError {
        match self {
            Self::Store(error) => error.into(),
            Self::TooLarge(over) => over.into(),
            Self::Query(error) => {
                tracing::error!(%error, "a selection ran for a request that selects nothing");
                StoreError::Invariant("only a mutation with a query target selects").into()
            }
        }
    }
}

impl Selector {
    pub(crate) fn new(
        source: PgSource,
        (now, caller): (DateTime, Caller),
        groq: GroqVersion,
        access: ReadAccess,
    ) -> Self {
        Self {
            source,
            now,
            caller,
            groq,
            access,
        }
    }

    /// The ids of at most `limit` documents `query` selects, judged as
    /// `view` leaves them: one parse, one evaluation, O(result) to read
    /// the ids. Items of the result that are not documents (no string
    /// `_id`) select nothing.
    pub(crate) fn select(
        &self,
        query: &str,
        params: &Object,
        view: TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, SelectFault> {
        let options = ParseOptions {
            version: self.groq,
            ..ParseOptions::default()
        };
        let compiled = liberty_groq::parse_with(query, &options).map_err(SelectFault::Query)?;
        let params = groq_params(params).map_err(SelectFault::Store)?;
        let context = EvalContext::bound(&self.caller, params, Limits::DEFAULT.query, self.now);
        let overlay = Overlay {
            base: &self.source,
            view,
            access: &self.access,
        };
        let result =
            liberty_groq::evaluate(&compiled, &overlay, &context).map_err(SelectFault::Query)?;
        let docs: &[GroqValue] = match &result {
            GroqValue::Array(items) => items,
            GroqValue::Object(_) => std::slice::from_ref(&result),
            _ => &[],
        };
        let mut ids = Vec::with_capacity(docs.len().min(limit));
        for doc in docs.iter().take(limit) {
            if let Some(GroqValue::String(id)) = doc.as_object().and_then(|o| o.get("_id")) {
                ids.push(id.parse().map_err(|error| {
                    SelectFault::Store(StoreError::InvalidDocument {
                        id: id.to_string(),
                        reason: format!("a selected `_id` is not a document id: {error}"),
                    })
                })?);
            }
        }
        Ok(ids)
    }
}

impl Selector {
    /// Whether the caller's [`ReadAccess`] allows reading stored document `doc`
    /// with id `id`. Enforced on every row fetched for a query selection so
    /// synthetic literal queries (e.g. `[{"_id":"secret"}]`) cannot bypass
    /// [`PgSource`]'s read grant filter.
    pub(crate) fn allows_doc(&self, id: &DocumentId, doc: &Value) -> Result<bool, StoreError> {
        self.access.allows_stored_value(&id.to_string(), doc)
    }
}

/// The request's `params` as the engine binds them. FIXME(compat-value),
/// as [`groq_value`].
fn groq_params(params: &Object) -> Result<Params, StoreError> {
    let mut out = Params::new();
    for (name, value) in params.iter() {
        let value = serde_json::to_value(value).map_err(|error| StoreError::InvalidDocument {
            id: name.as_str().to_owned(),
            reason: format!("a query parameter cannot be converted: {error}"),
        })?;
        out.insert(name.as_str().to_owned(), value);
    }
    Ok(out)
}
