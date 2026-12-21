//! Built-in functions: one file per namespace behind one [`Library`] trait;
//! [`call`] is the only dispatcher.

mod array;
mod datetime;
mod delta;
mod diff;
mod geo;
mod global;
mod library;
mod math;
mod pt;
mod sanity;
mod string;
mod unsupported;

pub(crate) use array::{ArrayFunc, ArrayLib};
pub(crate) use datetime::{DateTimeFunc, DateTimeLib};
pub(crate) use delta::{DeltaFunc, DeltaLib};
pub(crate) use diff::DiffFunc;
pub(crate) use geo::GeoFunc;
pub(crate) use global::{
    GlobalFunc, GlobalLib, ReferenceRecorder, has_reference, reference_ids, references_any,
};
pub(crate) use library::{Call, Library, Prepared, call, prepare};
pub(crate) use math::{MathFunc, MathLib};
pub(crate) use pt::{PtFunc, PtLib};
pub(crate) use sanity::{ReleasesFunc, ReleasesLib, SanityFunc, SanityLib};
pub(crate) use string::{StringFunc, StringLib};
pub(crate) use unsupported::{UnsupportedFunc, UnsupportedLib};
