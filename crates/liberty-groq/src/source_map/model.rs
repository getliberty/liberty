//! Public Content Source Map types and `O(1)` structurally shared internal
//! provenance trees.

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::value::{Key, Object, Value};

/// How array elements are addressed in source JSON paths (`resultSourceMap`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceMapMode {
    /// Numeric indices (`$['body'][0]['text']`), for `resultSourceMap=true`.
    Index,
    /// Keyed array selectors (`$['body'][?(@._key=='k1')]['text']`) whenever
    /// an array item is an object with a non-empty string `_key`, falling back
    /// to numeric index otherwise (`resultSourceMap=withKeyArraySelector`, OQ-13).
    WithKeyArraySelector,
}

/// A Content Source Map describing the source documents and JSON paths behind
/// values in a query result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceMap {
    /// Deduplicated source documents referenced by [`mappings`](Self::mappings).
    pub documents: Vec<SourceMapDocument>,
    /// Deduplicated, sorted source JSON paths referenced by
    /// [`mappings`](Self::mappings).
    pub paths: Vec<String>,
    /// Result `JSONPath` -> source mapping, sorted by result path.
    pub mappings: BTreeMap<String, SourceMapMapping>,
}

/// One document entry in [`SourceMap::documents`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceMapDocument {
    /// Document `_id` (or `_originalId` when overlaid by a perspective).
    pub id: String,
    /// Document `_type`.
    pub doc_type: String,
}

/// One entry of [`SourceMap::mappings`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceMapMapping {
    /// Where the mapped value came from.
    pub source: SourceMapSource,
}

/// Provenance descriptor in [`SourceMapMapping`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceMapSource {
    /// Value read from `documents[document]` at `paths[path]`.
    DocumentValue {
        /// Index into [`SourceMap::documents`].
        document: usize,
        /// Index into [`SourceMap::paths`].
        path: usize,
    },
}

/// One step along a path inside a source document.
#[derive(Clone, Debug)]
pub(super) enum PathSegment {
    /// Object attribute `['key']`.
    Attr(Key),
    /// Array element at `index`, with optional non-empty `_key`.
    Index { index: usize, key: Option<Arc<str>> },
}

/// Lightweight source-document identity carried directly on [`DocPath`].
/// Clones `Arc<str>` straight from `Value::String` (zero string allocation)
/// and drops immediately when a scanned document is rejected by a filter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct DocRef {
    pub(super) id: Arc<str>,
    pub(super) doc_type: Arc<str>,
}

/// One persistent linked node of a [`DocPath`]: pushing a segment is `O(1)`
/// and shares the entire prefix with parent/sibling paths.
#[derive(Debug)]
pub(super) struct PathLink {
    pub(super) parent: Option<Arc<Self>>,
    pub(super) segment: PathSegment,
}

/// A path from a source document's root (`$`). Cloning and pushing a segment
/// are both `O(1)`.
#[derive(Clone, Debug)]
pub(super) struct DocPath {
    pub(super) doc: Arc<DocRef>,
    pub(super) tail: Option<Arc<PathLink>>,
}

impl DocPath {
    /// Root path `$` for `doc`. `O(1)`.
    pub(super) const fn root(doc: Arc<DocRef>) -> Self {
        Self { doc, tail: None }
    }

    /// Appends `segment` without copying the prefix. `O(1)`.
    pub(super) fn push(&self, segment: PathSegment) -> Self {
        Self {
            doc: Arc::clone(&self.doc),
            tail: Some(Arc::new(PathLink {
                parent: self.tail.clone(),
                segment,
            })),
        }
    }

    /// Collects segments from root to tail. `O(depth)`.
    pub(super) fn segments(&self) -> Vec<&PathSegment> {
        let mut rev = Vec::new();
        let mut cursor = self.tail.as_deref();
        while let Some(link) = cursor {
            rev.push(&link.segment);
            cursor = link.parent.as_deref();
        }
        rev.reverse();
        rev
    }
}

/// Structurally shared provenance tree attached to an evaluated [`Value`].
/// Cloning any variant is `O(1)` (refcount bump only), preventing exponential
/// amplification on `{a: @, b: @}` DAG queries.
#[derive(Clone, Debug, Default)]
pub(super) enum Provenance {
    /// Directly from a source document at this path.
    Doc(DocPath),
    /// A constructed object whose attributes carry individual provenances.
    Object(Arc<IndexMap<Key, Self>>),
    /// A constructed array whose elements carry individual provenances.
    Array(Arc<[Self]>),
    /// A `score()`-decorated object: forwards every attribute except synthetic
    /// `_score`, which has no document provenance.
    WithoutScore(Arc<Self>),
    /// Computed, literal, or absent — no single document value source.
    #[default]
    None,
}

impl Provenance {
    /// Extracts `(id, doc_type)` directly from `Value::String` (`Arc::clone`,
    /// zero string allocation) and returns `Provenance::Doc` at root `$`. `O(1)`.
    pub(super) fn from_doc(value: &Value) -> Self {
        let Value::Object(obj) = value else {
            return Self::None;
        };
        // Perspectives (`drafts`, release stacks) put the real stored id in
        // `_originalId` and project `_id` to the published id.
        let Some(id) = str_attr(obj, "_originalId").or_else(|| str_attr(obj, "_id")) else {
            return Self::None;
        };
        let Some(doc_type) = str_attr(obj, "_type") else {
            return Self::None;
        };
        Self::Doc(DocPath::root(Arc::new(DocRef { id, doc_type })))
    }

    /// Wraps `self` so synthetic `_score` is never mapped to a document field.
    /// `O(1)`.
    pub(super) fn without_score(self) -> Self {
        match self {
            Self::None | Self::WithoutScore(_) => self,
            other => Self::WithoutScore(Arc::new(other)),
        }
    }

    /// Provenance of attribute `key` read from a value with `self` provenance.
    /// `O(1)` amortized.
    pub(super) fn attr(&self, key: &Key) -> Self {
        match self {
            Self::Doc(path) => Self::Doc(path.push(PathSegment::Attr(key.clone()))),
            Self::Object(fields) => fields.get(key).cloned().unwrap_or(Self::None),
            Self::WithoutScore(inner) => {
                if key.as_str() == "_score" {
                    Self::None
                } else {
                    inner.attr(key)
                }
            }
            Self::Array(_) | Self::None => Self::None,
        }
    }

    /// Provenance of element `index` (value `item`) read from an array with
    /// `self` provenance. `O(1)`.
    pub(super) fn elem(&self, index: usize, item: &Value) -> Self {
        match self {
            Self::Doc(path) => Self::Doc(path.push(PathSegment::Index {
                index,
                key: extract_key(item),
            })),
            Self::Array(items) => items.get(index).cloned().unwrap_or(Self::None),
            Self::Object(_) | Self::WithoutScore(_) | Self::None => Self::None,
        }
    }
}

fn str_attr(obj: &Object, key: &str) -> Option<Arc<str>> {
    match obj.get(key) {
        Some(Value::String(text)) => Some(Arc::clone(text)),
        _ => None,
    }
}

/// Extracts a non-empty string `_key` from an object value, if present. `O(1)` amortized.
pub(super) fn extract_key(value: &Value) -> Option<Arc<str>> {
    let Value::Object(obj) = value else {
        return None;
    };
    let Value::String(key) = obj.get("_key")? else {
        return None;
    };
    (!key.is_empty()).then(|| Arc::clone(key))
}

/// A value paired with its structurally shared provenance.
#[derive(Clone, Debug)]
pub(super) struct Tracked {
    pub(super) value: Value,
    pub(super) prov: Provenance,
}

impl Tracked {
    pub(super) const fn new(value: Value, prov: Provenance) -> Self {
        Self { value, prov }
    }

    pub(super) const fn untracked(value: Value) -> Self {
        Self {
            value,
            prov: Provenance::None,
        }
    }
}
