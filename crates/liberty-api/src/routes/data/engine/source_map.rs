//! Single-pass wire conversion and bounded JSON serialisation of an
//! `liberty_groq::SourceMap` inside `spawn_blocking`, capping combined
//! `result + resultSourceMap` bytes at the query slot's result limit.

use axum::body::Bytes;
use liberty_groq::{LimitExceeded, SourceMap, SourceMapSource as GroqSource};
use liberty_wire::{ContentSourceMap, SourceMapDocument, SourceMapMapping, SourceMapSource};
use serde_json::ser::CompactFormatter;

use crate::admission::bounded_json::bounded_json;
use crate::error::ApiError;

/// Key prefix and empty sentinel written immediately after `result` when
/// `result_source_map` is present on [`liberty_wire::QueryResponse`].
const SOURCE_MAP_PREFIX: &[u8] = br#","resultSourceMap":"#;
const EMPTY_SOURCE_MAP: &[u8] = br#"{"documents":[],"mappings":{},"paths":[]}"#;

/// Splits the `,"resultSourceMap":{"documents":[],"mappings":{},"paths":[]}`
/// sentinel at the start of `tail` so pre-serialised source-map bytes splice
/// zero-copy right after `,"resultSourceMap":`. `O(1)`.
pub(super) fn split_placeholder(mut tail: Bytes) -> Result<(Bytes, Bytes), ApiError> {
    let expected = SOURCE_MAP_PREFIX.len() + EMPTY_SOURCE_MAP.len();
    if !tail.starts_with(SOURCE_MAP_PREFIX)
        || tail.get(SOURCE_MAP_PREFIX.len()..expected) != Some(EMPTY_SOURCE_MAP)
    {
        return Err(ApiError::internal(
            "query response envelope has no resultSourceMap placeholder".to_owned(),
        ));
    }
    let mid = tail.split_to(SOURCE_MAP_PREFIX.len());
    let rest = tail.split_off(EMPTY_SOURCE_MAP.len());
    Ok((mid, rest))
}

/// Converts `map` (when present) into its wire DTO and serialises it ONCE into
/// a bounded `Vec<u8>`, failing fast with [`LimitExceeded::OutputBytes`] if
/// `result_len + map_bytes > limit`. Drops the DTO before returning so the
/// async worker never serialises or retains it.
pub(super) fn serialize(
    map: Option<SourceMap>,
    limit: u64,
    result_len: usize,
) -> Result<Option<Vec<u8>>, liberty_groq::Error> {
    let Some(map) = map else {
        return Ok(None);
    };
    let wire = to_wire(map);
    let remaining = limit.saturating_sub(result_len as u64);
    serialize_bounded(&wire, remaining, limit).map(Some)
}

fn to_wire(map: SourceMap) -> ContentSourceMap {
    let documents = map
        .documents
        .into_iter()
        .map(|doc| SourceMapDocument {
            id: doc.id,
            doc_type: doc.doc_type,
            project_id: None,
            dataset: None,
        })
        .collect();
    let mappings = map
        .mappings
        .into_iter()
        .map(|(path, mapping)| {
            let GroqSource::DocumentValue { document, path: p } = mapping.source;
            (
                path,
                SourceMapMapping::Value {
                    source: SourceMapSource::DocumentValue { document, path: p },
                },
            )
        })
        .collect();
    ContentSourceMap {
        documents,
        mappings,
        paths: map.paths,
    }
}

fn serialize_bounded(
    map: &ContentSourceMap,
    remaining: u64,
    total_limit: u64,
) -> Result<Vec<u8>, liberty_groq::Error> {
    bounded_json(map, remaining, CompactFormatter).map_err(|err| {
        if err.is_io() {
            liberty_groq::Error::Limit(LimitExceeded::OutputBytes { limit: total_limit })
        } else {
            liberty_groq::Error::Internal {
                invariant: liberty_groq::Invariant::JsonSerialisation(err.to_string()),
                span: 0..0,
            }
        }
    })
}
