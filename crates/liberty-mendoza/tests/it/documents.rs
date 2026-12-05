//! The crate under test works on `liberty_value::Value`; the fixtures and
//! strategies build `serde_json::Value`. These wrappers convert at the
//! boundary, so tests read and compare `serde_json` documents.
//!
//! Numbers come back as JavaScript reads them: an integral double within
//! ±2^53 is an integer (`1.0` becomes `1`). Expected documents that may
//! hold such floats go through [`normal`] first.

use liberty_mendoza::{
    DiffOptions, DiffStats, Error, Patch, apply_patch, create_double_patch, create_patch,
    create_patch_with_stats,
};
use liberty_value::Value;

type Json = serde_json::Value;

/// `json` as a document value.
pub(crate) fn value(json: &Json) -> Value {
    Value::try_from(json).expect("test documents convert")
}

/// `value` as `serde_json`.
pub(crate) fn json(value: &Value) -> Json {
    Json::from(value)
}

/// `json` with its numbers as JavaScript reads them.
pub(crate) fn normal(json: &Json) -> Json {
    self::json(&value(json))
}

/// [`apply_patch`] on `serde_json` documents.
pub(crate) fn apply(left: &Json, patch: &Patch) -> Result<Json, Error> {
    apply_patch(&value(left), patch).map(|right| json(&right))
}

/// [`create_patch`] on `serde_json` documents.
pub(crate) fn diff(left: &Json, right: &Json) -> Result<Patch, Error> {
    create_patch(&value(left), &value(right))
}

/// [`create_double_patch`] on `serde_json` documents.
pub(crate) fn double_diff(left: &Json, right: &Json) -> Result<(Patch, Patch), Error> {
    create_double_patch(&value(left), &value(right))
}

/// [`create_patch_with_stats`] on `serde_json` documents.
pub(crate) fn diff_with_stats(
    left: &Json,
    right: &Json,
    options: DiffOptions,
) -> Result<(Patch, DiffStats), Error> {
    create_patch_with_stats(&value(left), &value(right), options)
}
