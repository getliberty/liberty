//! `_sanityAsset` pointer restoration, reference clean-up dispatch, and
//! literal CDN URL counting in one copy-on-write, `MAX_DEPTH`-bounded pass.
//!
//! `O(nodes + string_bytes)` time, `O(depth)` stack space, zero container
//! rebuilds and zero path allocations on untouched subtrees.

use std::fmt::Write as _;

use liberty_core::AssetId;
use liberty_value::{Array, ArrayBuilder, MAX_DEPTH, Object, ObjectBuilder, Value};

use super::options::{TransformOptions, TransformReport};
use super::references::apply_reference_rules;
use super::urls::{RemoteAssets, count_literal_cdn_urls};
use crate::{Error, Result};

pub(super) enum NodeOutcome {
    Unchanged,
    Replace(Value),
    Drop,
}

/// Borrowed JSON path segment pushed on the stack during traversal; formatted
/// into a `String` only when returning an error (zero hot-path allocations).
pub(super) enum PathSegment<'a> {
    Key(&'a str),
    Index(usize),
}

/// Restores `_sanityAsset` pointers in place, applies
/// [`super::REFERENCE_CLEANUP_RULES`], refuses remote asset pointers (Q8), and
/// counts literal CDN URLs without rewriting them (Q7), enforcing
/// [`liberty_value::MAX_DEPTH`].
///
/// Copy-on-write: untouched subtrees (and untouched documents) share storage
/// with `doc` (`O(nodes + string_bytes)` time, `O(depth)` stack space).
pub fn transform_document(
    doc: Value,
    options: &TransformOptions<'_>,
) -> Result<(Value, TransformReport)> {
    transform_with(doc, options, &mut RemoteAssets::Refuse)
}

pub(crate) fn transform_with(
    doc: Value,
    options: &TransformOptions<'_>,
    remote: &mut RemoteAssets,
) -> Result<(Value, TransformReport)> {
    let mut report = TransformReport::default();
    let mut path = Vec::new();
    let transformed =
        match transform_value(&doc, 0, false, options, &mut path, &mut report, remote)? {
            NodeOutcome::Unchanged => doc,
            NodeOutcome::Replace(val) => val,
            NodeOutcome::Drop => Value::Null,
        };
    Ok((transformed, report))
}

fn transform_value<'a>(
    value: &'a Value,
    depth: usize,
    in_system: bool,
    options: &TransformOptions<'_>,
    path: &mut Vec<PathSegment<'a>>,
    report: &mut TransformReport,
    remote: &mut RemoteAssets,
) -> Result<NodeOutcome> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(NodeOutcome::Unchanged),
        Value::String(text) => {
            report.literal_cdn_urls =
                report
                    .literal_cdn_urls
                    .saturating_add(count_literal_cdn_urls(
                        text.as_str(),
                        options.literal_cdn_hosts,
                    ));
            Ok(NodeOutcome::Unchanged)
        }
        Value::Array(array) => {
            let next_depth = enter_container(depth, path)?;
            transform_array(array, next_depth, in_system, options, path, report, remote)
        }
        Value::Object(object) => {
            let next_depth = enter_container(depth, path)?;
            transform_object(object, next_depth, in_system, options, path, report, remote)
        }
    }
}

fn transform_array<'a>(
    array: &'a Array,
    depth: usize,
    in_system: bool,
    options: &TransformOptions<'_>,
    path: &mut Vec<PathSegment<'a>>,
    report: &mut TransformReport,
    remote: &mut RemoteAssets,
) -> Result<NodeOutcome> {
    let mut builder: Option<ArrayBuilder> = None;
    for (idx, item) in array.iter().enumerate() {
        path.push(PathSegment::Index(idx));
        let outcome = transform_value(item, depth, in_system, options, path, report, remote)?;
        path.pop();
        match outcome {
            NodeOutcome::Unchanged => {
                if let Some(b) = builder.as_mut() {
                    b.push(item.clone());
                }
            }
            NodeOutcome::Replace(updated) => {
                builder
                    .get_or_insert_with(|| clone_array_prefix(array, idx))
                    .push(updated);
            }
            // Matches JS `delete parent[index]` + `JSON.stringify` (`IMP/references.ts:78`).
            NodeOutcome::Drop => {
                builder
                    .get_or_insert_with(|| clone_array_prefix(array, idx))
                    .push(Value::Null);
            }
        }
    }
    Ok(match builder {
        Some(b) => NodeOutcome::Replace(Value::Array(b.build())),
        None => NodeOutcome::Unchanged,
    })
}

fn transform_object<'a>(
    object: &'a Object,
    depth: usize,
    in_system: bool,
    options: &TransformOptions<'_>,
    path: &mut Vec<PathSegment<'a>>,
    report: &mut TransformReport,
    remote: &mut RemoteAssets,
) -> Result<NodeOutcome> {
    let mut restored_asset: Option<AssetId> = None;
    let mut builder: Option<ObjectBuilder> = None;

    for (idx, (key, val)) in object.iter().enumerate() {
        let key_str = key.as_str();
        if key_str == "_sanityAsset" {
            restored_asset = remote.resolve(val, path)?;
            if restored_asset.is_some() {
                builder.get_or_insert_with(|| clone_object_prefix(object, idx));
            }
            continue;
        }
        let child_in_system = in_system || (depth == 1 && key_str == "_system");
        path.push(PathSegment::Key(key_str));
        let outcome = transform_value(val, depth, child_in_system, options, path, report, remote)?;
        path.pop();
        match outcome {
            NodeOutcome::Unchanged => {
                if let Some(b) = builder.as_mut() {
                    b.insert(key.clone(), val.clone());
                }
            }
            NodeOutcome::Replace(updated) => {
                let b = builder.get_or_insert_with(|| clone_object_prefix(object, idx));
                b.insert(key.clone(), updated);
            }
            NodeOutcome::Drop => {
                builder.get_or_insert_with(|| clone_object_prefix(object, idx));
            }
        }
    }

    if let Some(asset_id) = restored_asset {
        return Ok(finish_restored_asset(builder, asset_id, options, report));
    }
    Ok(finalize_object(object, builder, in_system, options, report))
}

fn finalize_object(
    original: &Object,
    builder: Option<ObjectBuilder>,
    in_system: bool,
    options: &TransformOptions<'_>,
    report: &mut TransformReport,
) -> NodeOutcome {
    match builder {
        Some(b) => {
            let built = b.build();
            if built.get("_ref").is_some() {
                match apply_reference_rules(&built, in_system, options, report) {
                    NodeOutcome::Unchanged => NodeOutcome::Replace(Value::Object(built)),
                    other => other,
                }
            } else {
                NodeOutcome::Replace(Value::Object(built))
            }
        }
        None if original.get("_ref").is_some() => {
            apply_reference_rules(original, in_system, options, report)
        }
        None => NodeOutcome::Unchanged,
    }
}

fn finish_restored_asset(
    builder: Option<ObjectBuilder>,
    asset_id: AssetId,
    options: &TransformOptions<'_>,
    report: &mut TransformReport,
) -> NodeOutcome {
    let mut b = builder.unwrap_or_else(|| ObjectBuilder::with_capacity(2));
    if b.is_empty() {
        b.insert("_type", Value::from(asset_id.kind.family().prefix()));
    }
    let target = match options
        .rehashed_assets
        .and_then(|rehashed| rehashed.get(&asset_id))
    {
        Some(rehashed) => rehashed.clone(),
        None => asset_id,
    };
    let mut ref_obj = ObjectBuilder::with_capacity(2);
    ref_obj.insert("_ref", Value::from(target.to_string()));
    ref_obj.insert("_type", Value::from("reference"));
    b.insert("asset", Value::Object(ref_obj.build()));
    report.restored_assets.push(target);
    NodeOutcome::Replace(Value::Object(b.build()))
}

fn clone_array_prefix(array: &Array, count: usize) -> ArrayBuilder {
    let mut b = ArrayBuilder::default();
    for item in array.iter().take(count) {
        b.push(item.clone());
    }
    b
}

fn clone_object_prefix(object: &Object, count: usize) -> ObjectBuilder {
    let mut b = ObjectBuilder::with_capacity(object.len() + 1);
    for (k, v) in object.iter().take(count) {
        b.insert(k.clone(), v.clone());
    }
    b
}

fn enter_container(depth: usize, path: &[PathSegment<'_>]) -> Result<usize> {
    let next = depth.saturating_add(1);
    if next > MAX_DEPTH {
        return Err(Error::MaxDepthExceeded {
            max_depth: MAX_DEPTH,
            path: format_path(path),
        });
    }
    Ok(next)
}

pub(super) fn format_path(path: &[PathSegment<'_>]) -> String {
    if path.is_empty() {
        return "$".to_owned();
    }
    let mut out = String::new();
    for (i, seg) in path.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        match seg {
            PathSegment::Key(key) => out.push_str(key),
            PathSegment::Index(idx) => {
                if write!(out, "[{idx}]").is_err() {
                    break;
                }
            }
        }
    }
    out
}
