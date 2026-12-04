//! The source trait and what a scan returns.

use std::fmt;

use super::ScanRequest;
use crate::value::Value;

/// Where `*` and `->` read documents.
///
/// Documents are *presented*: the perspective is already applied, so the
/// evaluator never sees documents the caller may not see.
pub trait DocumentSource {
    /// The documents of `*`, in scan order, honouring [`Scan::guarantee`].
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError>;

    /// Documents by `_id`, in request order; `None` when missing or not
    /// visible.
    fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError>;

    /// One document by `_id` (each `->`): `None` when missing or not
    /// visible. The default asks [`get`](Self::get) for a one-element batch;
    /// a source with a direct lookup overrides it to skip the `Vec`.
    fn get_one(&self, id: &str) -> Result<Option<Value>, SourceError> {
        Ok(self.get(&[id])?.into_iter().next().flatten())
    }
}

/// The documents of one scan.
pub struct Scan<'a> {
    pub docs: Box<dyn Iterator<Item = Result<Value, SourceError>> + 'a>,
    pub guarantee: Guarantee,
}

/// Which parts of a [`ScanRequest`] the source already applied: one variant
/// per valid combination (a slice is only exact on filtered, ordered
/// documents, so there is no "sliced" without both). The evaluator always
/// re-applies the filter, and the order and slice where not applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Guarantee {
    /// Nothing: the evaluator applies the filter, order and slice.
    #[default]
    None,
    /// Only documents matching every constraint are returned.
    Filtered,
    /// In the requested order (ties in scan order), not filtered: an
    /// index-ordered scan with a filter the source cannot express. The
    /// evaluator's filter keeps the order, so it need not sort.
    Ordered,
    /// Filtered and ordered.
    FilteredOrdered,
    /// Filtered, ordered, and only the requested slice.
    Exact,
}

impl Guarantee {
    /// Only documents matching every constraint are returned.
    pub fn filtered(self) -> bool {
        matches!(self, Self::Filtered | Self::FilteredOrdered | Self::Exact)
    }

    /// Documents come in the requested order.
    pub fn ordered(self) -> bool {
        matches!(self, Self::Ordered | Self::FilteredOrdered | Self::Exact)
    }

    /// Only the requested slice is returned.
    pub fn sliced(self) -> bool {
        self == Self::Exact
    }
}

/// A source failed (I/O, storage). Evaluation propagates it as an error,
/// never as an empty result. It keeps the adapter's own typed error, so the
/// caller that built the source recovers it ([`SourceError::downcast`]) and
/// maps it as that type (a scan limit, overload or timeout is no 500).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SourceError(Box<dyn std::error::Error + Send + Sync>);

impl SourceError {
    /// Wraps the underlying failure.
    pub fn new(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self(error.into())
    }

    /// The underlying failure as the adapter's error type `E`, or this
    /// error unchanged when it is another type.
    pub fn downcast<E: std::error::Error + Send + Sync + 'static>(self) -> Result<E, Self> {
        self.0.downcast::<E>().map(|error| *error).map_err(Self)
    }
}

impl fmt::Debug for Scan<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scan")
            .field("guarantee", &self.guarantee)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::SourceError;

    #[derive(Debug, PartialEq, thiserror::Error)]
    #[error("adapter failure {0}")]
    struct Adapter(u8);

    #[test]
    fn the_adapter_error_comes_back_typed() {
        let typed = SourceError::new(Adapter(7)).downcast::<Adapter>();
        assert_eq!(typed.ok(), Some(Adapter(7)));
        let other = SourceError::new("text").downcast::<Adapter>();
        assert_eq!(other.map_err(|e| e.to_string()), Err("text".to_owned()));
    }
}
