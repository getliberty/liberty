//! [`Probe`]: a source that reads no stored document. Compiling a listener
//! filter or a grant filter evaluates it once to capture the one scan the
//! filter asks for, this crate's one pushdown analysis
//! ([`Probe::single_scan`]); testing one changed document serves that
//! document as the only one of `*` ([`Probe::serving`]). Either refuses a
//! dereference (`->`) with its caller's message ([`Refused`]).

use std::cell::RefCell;

use super::{DocumentSource, Guarantee, Scan, ScanRequest, SourceError};
use crate::error::Error;
use crate::eval::EvalContext;
use crate::query::{Query, evaluate};
use crate::value::Value;

/// Serves at most one document, records scans when asked to, refuses
/// dereferences.
pub struct Probe<'a> {
    doc: Option<&'a Value>,
    scans: Option<RefCell<Vec<ScanRequest>>>,
    refusal: &'static str,
}

impl<'a> Probe<'a> {
    /// No document; records every scan (`into_scans`). A dereference
    /// fails with `refusal`.
    fn recording(refusal: &'static str) -> Self {
        Self {
            doc: None,
            scans: Some(RefCell::default()),
            refusal,
        }
    }

    /// The scan `query` asks for under `cx` when it asks for exactly one
    /// (`None`: none, or more than one): the one way a listener's or a
    /// grant's filter is analysed. One evaluation over no documents; a
    /// dereference fails with `refusal`.
    pub fn single_scan(
        query: &Query,
        cx: &EvalContext,
        refusal: &'static str,
    ) -> Result<Option<ScanRequest>, Error> {
        let probe = Self::recording(refusal);
        evaluate(query, &probe, cx)?;
        let mut scans = probe.into_scans();
        Ok(match (scans.pop(), scans.is_empty()) {
            (Some(request), true) => Some(request),
            _ => None,
        })
    }

    /// `doc` as the only document of `*`; records nothing. A dereference
    /// fails with `refusal`.
    pub fn serving(doc: &'a Value, refusal: &'static str) -> Self {
        Self {
            doc: Some(doc),
            scans: None,
            refusal,
        }
    }

    /// The scans asked of it, in order (none unless `recording`).
    fn into_scans(self) -> Vec<ScanRequest> {
        match self.scans {
            Some(scans) => scans.into_inner(),
            // A serving probe records nothing: no scans is its answer.
            None => Vec::new(),
        }
    }
}

impl DocumentSource for Probe<'_> {
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        if let Some(scans) = &self.scans {
            scans.borrow_mut().push(request.clone());
        }
        Ok(Scan {
            docs: Box::new(self.doc.cloned().map(Ok).into_iter()),
            guarantee: Guarantee::default(),
        })
    }

    fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        Err(SourceError::new(Refused(self.refusal)))
    }
}

/// A [`Probe`] was asked for another document (`->`): the message its
/// caller gave.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Refused(&'static str);
