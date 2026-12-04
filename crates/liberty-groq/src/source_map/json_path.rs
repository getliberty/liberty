//! Budgeted `JSONPath` formatting (matching `@sanity/client` `src/csm/jsonPath.ts`
//! and oracle `result-source-map`, OQ-13) and final [`SourceMap`] compaction.
//!
//! Every visited provenance node charges a step (polling the deadline) and every
//! emitted mapping charges its bytes against `QueryLimits::memory.output` before
//! allocating, bounding CPU and memory even on `{a: @, b: @}` DAG results.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::model::{
    DocRef, PathSegment, Provenance, SourceMap, SourceMapDocument, SourceMapMapping, SourceMapMode,
    SourceMapSource,
};
use crate::eval::Evaluator;
use crate::source::DocumentSource;
use crate::value::Value;
use crate::{Error, Invariant};

/// Conservative per-mapping JSON + map-entry byte overhead charged against the
/// evaluation's output byte budget before allocating a mapping entry.
const MAPPING_ENTRY_BYTES: u64 = 72;

/// One step in a result `JSONPath` (always string keys or numeric indices).
enum ResultStep<'a> {
    Attr(&'a str),
    Index(usize),
}

/// Builds the compacted, deterministic [`SourceMap`] from `(root_value, root_prov)`,
/// enforcing the evaluator's step, byte and deadline budgets.
/// `O(M log M + P)` where `M` is the number of mappings and `P` total path bytes.
pub(super) fn build_source_map<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    root_value: &Value,
    root_prov: &Provenance,
    mode: SourceMapMode,
) -> Result<SourceMap, Error> {
    let mut ordered: BTreeMap<String, (Arc<DocRef>, String)> = BTreeMap::new();
    let mut stack = Vec::new();
    collect(ev, root_value, root_prov, &mut stack, mode, &mut ordered)?;
    if ordered.is_empty() {
        return Ok(SourceMap::default());
    }
    compact(ev, ordered)
}

fn collect<'a, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &'a Value,
    prov: &Provenance,
    stack: &mut Vec<ResultStep<'a>>,
    mode: SourceMapMode,
    out: &mut BTreeMap<String, (Arc<DocRef>, String)>,
) -> Result<(), Error> {
    ev.tick()?;
    match prov {
        Provenance::Doc(path) => {
            let result_path = format_result_path(stack);
            let source_path = format_source_path(&path.segments(), mode);
            let cost = (result_path.len() as u64)
                .saturating_add(source_path.len() as u64)
                .saturating_add(MAPPING_ENTRY_BYTES);
            ev.charge_bytes(cost)?;
            out.insert(result_path, (Arc::clone(&path.doc), source_path));
        }
        Provenance::Object(fields) => {
            let Value::Object(obj) = value else {
                return Ok(());
            };
            for (key, field_val) in obj.iter() {
                if let Some(field_prov) = fields.get(key) {
                    stack.push(ResultStep::Attr(key.as_str()));
                    collect(ev, field_val, field_prov, stack, mode, out)?;
                    stack.pop();
                }
            }
        }
        Provenance::Array(items) => {
            let Value::Array(vals) = value else {
                return Ok(());
            };
            for (index, (val, item_prov)) in vals.iter().zip(items.iter()).enumerate() {
                stack.push(ResultStep::Index(index));
                collect(ev, val, item_prov, stack, mode, out)?;
                stack.pop();
            }
        }
        Provenance::WithoutScore(inner) => {
            let Value::Object(obj) = value else {
                return Ok(());
            };
            for (key, field_val) in obj.iter() {
                if key.as_str() == "_score" {
                    continue;
                }
                let field_prov = inner.attr(key);
                stack.push(ResultStep::Attr(key.as_str()));
                collect(ev, field_val, &field_prov, stack, mode, out)?;
                stack.pop();
            }
        }
        Provenance::None => {}
    }
    Ok(())
}

/// Compacts sorted `ordered` entries into deduplicated `documents`, sorted
/// deduplicated `paths`, and indexed `mappings` without double-cloning paths.
/// `O(M log M)`.
fn compact<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    ordered: BTreeMap<String, (Arc<DocRef>, String)>,
) -> Result<SourceMap, Error> {
    let mut path_set: BTreeSet<&str> = BTreeSet::new();
    for (_, source_path) in ordered.values() {
        ev.tick()?;
        path_set.insert(source_path.as_str());
    }
    let paths: Vec<String> = path_set.into_iter().map(str::to_owned).collect();
    let path_index: HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.as_str(), idx))
        .collect();

    let mut documents: Vec<SourceMapDocument> = Vec::new();
    let mut doc_remap: HashMap<Arc<DocRef>, usize> = HashMap::new();
    let mut mappings: BTreeMap<String, SourceMapMapping> = BTreeMap::new();

    for (result_path, (doc, source_path)) in ordered {
        ev.tick()?;
        let document = *doc_remap.entry(doc).or_insert_with_key(|doc| {
            let idx = documents.len();
            documents.push(SourceMapDocument {
                id: doc.id.to_string(),
                doc_type: doc.doc_type.to_string(),
            });
            idx
        });
        let Some(&path) = path_index.get(source_path.as_str()) else {
            return Err(Error::Internal {
                invariant: Invariant::JsonSerialisation(format!(
                    "source map path missing from table: {source_path}"
                )),
                span: 0..0,
            });
        };
        mappings.insert(
            result_path,
            SourceMapMapping {
                source: SourceMapSource::DocumentValue { document, path },
            },
        );
    }

    Ok(SourceMap {
        documents,
        paths,
        mappings,
    })
}

fn format_result_path(steps: &[ResultStep<'_>]) -> String {
    let mut out = String::from("$");
    for step in steps {
        match step {
            ResultStep::Attr(key) => push_attr(&mut out, key),
            ResultStep::Index(index) => push_index(&mut out, *index),
        }
    }
    out
}

fn format_source_path(segments: &[&PathSegment], mode: SourceMapMode) -> String {
    let mut out = String::from("$");
    for segment in segments {
        match segment {
            PathSegment::Attr(key) => push_attr(&mut out, key.as_str()),
            PathSegment::Index { key: Some(key), .. }
                if mode == SourceMapMode::WithKeyArraySelector =>
            {
                push_key_selector(&mut out, key);
            }
            PathSegment::Index { index, .. } => push_index(&mut out, *index),
        }
    }
    out
}

/// Appends `[<index>]` with zero heap allocation. `O(log10 index)`.
fn push_index(out: &mut String, mut index: usize) {
    const DIGITS: &[u8; 10] = b"0123456789";
    out.push('[');
    if index == 0 {
        out.push('0');
    } else {
        let mut buf = [0u8; 20];
        let mut pos = buf.len();
        while index > 0 {
            pos -= 1;
            buf[pos] = DIGITS[index % 10];
            index /= 10;
        }
        for &byte in &buf[pos..] {
            out.push(char::from(byte));
        }
    }
    out.push(']');
}

/// Appends `['<escaped>']`, matching `@sanity/client` `jsonPath.ts` escaping. `O(|key|)`.
fn push_attr(out: &mut String, key: &str) {
    out.push_str("['");
    for ch in key.chars() {
        match ch {
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push_str("']");
}

/// Appends `[?(@._key=='<escaped>')]`, matching `@sanity/client` `jsonPath.ts`. `O(|key|)`.
fn push_key_selector(out: &mut String, key: &str) {
    out.push_str("[?(@._key=='");
    for ch in key.chars() {
        match ch {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push_str("')]");
}
