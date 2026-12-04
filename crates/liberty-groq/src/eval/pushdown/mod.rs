//! Pushdown: what a scan of `*` asks its source for (Contract C1). The
//! filter of `*[filter]` becomes constraints (`constraints`); an
//! `| order(…)` by plain paths directly on it becomes the request's order
//! (`ordered`); a slice or index directly on either becomes the request's
//! slice; `scan` streams the answer, re-applying whatever the source did
//! not guarantee.

mod constraints;
mod ordered;
mod pushed;
mod scan;

pub(crate) use ordered::OrderedScan;
pub(crate) use pushed::PushedScan;
pub(crate) use scan::{DocumentScan, slice};
