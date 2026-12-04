//! Where `*` and `->` get their documents: the [`DocumentSource`] contract
//! (M1 read-path plan, Contract C1), the in-memory reference source and
//! [`Probe`], the source that reads no stored document.
//!
//! A source may push a [`ScanRequest`] down (filter, order, slice) and says
//! in its [`Guarantee`] which parts it applied; the evaluator always
//! re-applies the full filter and whatever the guarantee does not cover, so
//! pushdown never changes a result.

mod constraint;
mod memory;
mod probe;
mod request;
mod scan;

pub use constraint::{CompareOp, Constraint, Scalar};
pub(crate) use constraint::{ID_ATTRIBUTE, TYPE_ATTRIBUTE};
pub use memory::MemorySource;
pub use probe::{Probe, Refused};
pub use request::{AttrPath, OrderKey, Residual, ScanRequest, Slice};
pub use scan::{DocumentSource, Guarantee, Scan, SourceError};
