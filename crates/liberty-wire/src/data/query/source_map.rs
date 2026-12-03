//! Content Source Map (`resultSourceMap`) wire DTOs for `/data/query`
//! (OQ-13; oracle `result-source-map`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the `resultSourceMap` URL parameter asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResultSourceMapMode {
    /// `resultSourceMap=true`: numeric array selectors (`$['body'][0]['text']`).
    Index,
    /// `resultSourceMap=withKeyArraySelector`: `_key` filter selectors for keyed
    /// array items (`$['body'][?(@._key=='k1')]['text']`), numeric otherwise.
    WithKeyArraySelector,
}

/// The `resultSourceMap` object of [`QueryResponse`](super::QueryResponse).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentSourceMap {
    /// Source documents referenced by [`mappings`](Self::mappings).
    pub documents: Vec<SourceMapDocument>,
    /// Result `JSONPath` -> source mapping.
    pub mappings: BTreeMap<String, SourceMapMapping>,
    /// Source JSON paths referenced by [`mappings`](Self::mappings).
    pub paths: Vec<String>,
}

/// One source document entry in [`ContentSourceMap::documents`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapDocument {
    /// Document `_id`.
    #[serde(rename = "_id")]
    pub id: String,
    /// Document `_type`.
    #[serde(rename = "_type")]
    pub doc_type: String,
    /// Cross-dataset reference project id, when present.
    #[serde(
        rename = "_projectId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub project_id: Option<String>,
    /// Cross-dataset reference dataset name, when present.
    #[serde(rename = "_dataset", default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
}

/// One entry of [`ContentSourceMap::mappings`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SourceMapMapping {
    /// A value originating from a single source.
    Value {
        /// Where the value originated.
        source: SourceMapSource,
    },
}

/// Source descriptor of a [`SourceMapMapping`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SourceMapSource {
    /// Value read from `documents[document]` at `paths[path]`.
    DocumentValue {
        /// Index into [`ContentSourceMap::documents`].
        document: usize,
        /// Index into [`ContentSourceMap::paths`].
        path: usize,
    },
    /// Literal value not from a document.
    Literal,
    /// Value with unknown provenance.
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Oracle `result-source-map`: exact JSON round-trip.
    #[test]
    fn content_source_map_matches_hosted_shape() {
        let wire = json!({
            "documents": [{"_id": "s1", "_type": "post"}],
            "mappings": {
                "$['name']": {
                    "source": {"document": 0, "path": 0, "type": "documentValue"},
                    "type": "value"
                },
                "$['texts'][0]": {
                    "source": {"document": 0, "path": 1, "type": "documentValue"},
                    "type": "value"
                }
            },
            "paths": [
                "$['author']['name']",
                "$['body'][?(@._key=='k1')]['text']"
            ]
        });
        let map: ContentSourceMap = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(map.documents.len(), 1);
        assert_eq!(map.paths.len(), 2);
        assert_eq!(serde_json::to_value(&map).unwrap(), wire);
    }
}
