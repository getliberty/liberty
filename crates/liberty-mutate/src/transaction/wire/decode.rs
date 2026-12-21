//! `/data/mutate`'s `mutations` array into typed [`Mutation`]s: each item an object with exactly one key,
//! `create`, `createOrReplace`, `createIfNotExists`, `delete` or `patch`.

use liberty_core::DocumentId;
use liberty_value::{Array, Str, Value};
use serde::Deserialize;

use crate::error::Error;
use crate::patch::{ActionPatch, CompiledPatch, Patch, PatchOp, PatchOps, Target};
use crate::transaction::document::{Document, InvalidDocument, NewDocument};
use crate::transaction::mutation::Mutation;
use crate::transaction::wire::delete;
use crate::transaction::wire::value_de::{ShapeError, ValueDeserializer};

/// Mutation `index` of the request cannot be decoded.
#[derive(Debug, thiserror::Error)]
#[error("mutation {index}: {kind}")]
pub struct MutationDecodeError {
    /// The position of the mutation in `mutations` (0-based).
    pub index: usize,
    /// What is wrong with it.
    pub kind: MutationDecodeErrorKind,
}

/// What is wrong with one mutation object. Every kind is the client's
/// error (the API answers 400 `mutationError` with the index).
#[derive(Debug, thiserror::Error)]
pub enum MutationDecodeErrorKind {
    /// The item is not a JSON object.
    #[error("a mutation must be an object")]
    NotAnObject,
    /// The object has this many keys instead of one.
    #[error("a mutation must have exactly one key, this one has {0}")]
    KeyCount(usize),
    /// The one key is not a mutation kind.
    #[error(
        "unknown mutation `{0}`, expected `create`, `createOrReplace`, \
         `createIfNotExists`, `delete` or `patch`"
    )]
    UnknownKind(Str),
    /// The document of a create is not valid.
    #[error(transparent)]
    InvalidDocument(#[from] InvalidDocument),
    /// A `delete` or `patch` object has the wrong shape (serde's message:
    /// an unknown key, no `id` or `query`, a value of the wrong type).
    #[error("{0}")]
    Malformed(String),
    /// A patch's paths or `diffMatchPatch` texts do not compile.
    #[error(transparent)]
    Patch(#[from] Error),
}

impl From<ShapeError> for MutationDecodeErrorKind {
    fn from(error: ShapeError) -> Self {
        Self::Malformed(error.0)
    }
}

/// Decodes the request's `mutations`, in order. Documents are taken from
/// `items` as they are (an O(1) clone each, key order kept); `delete` and
/// `patch` objects are read by the crate's serde readers straight from the
/// value, and patches compiled. O(size of the delete and patch objects +
/// number of documents) plus the documents' checks (O(size), see
/// [`Document::new`]).
///
/// Bounds come from the parse and the existing limits: `items` was parsed
/// within [`liberty_value::MAX_DEPTH`] from a body the caller capped at
/// `Limits::write.max_mutation_bytes`, and patches compile within
/// `Limits::patch`.
pub fn decode_mutations(items: &Array) -> Result<Vec<Mutation>, MutationDecodeError> {
    let mut mutations = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mutation = decode(item).map_err(|kind| MutationDecodeError { index, kind })?;
        mutations.push(mutation);
    }
    Ok(mutations)
}

/// Decodes the operations of a patch that names no document: an action's
/// `patch`, whose document the action names. Its
/// keys are operations only (`set`, `unset`, `insert`, …); the caller
/// builds the [`Patch`] with its target and compiles it, and puts the
/// action's index on an error. O(size of `ops`).
pub fn decode_patch_ops(ops: &Value) -> Result<Vec<PatchOp>, MutationDecodeErrorKind> {
    Ok(PatchOps::deserialize(ValueDeserializer(ops))?.0)
}

impl ActionPatch {
    /// Decode a patch without a target, preserving its optional revision guard.
    pub fn decode(patch: &Value) -> Result<Self, MutationDecodeErrorKind> {
        Ok(Self::deserialize(ValueDeserializer(patch))?)
    }
}

/// Decodes and compiles a targetless action `patch` object (operations plus
/// optional `ifRevisionID`, rejecting `id`/`query`/`params`) targeting
/// `target`. O(size of `patch`).
pub fn decode_action_patch(
    target: DocumentId,
    patch: &Value,
) -> Result<CompiledPatch, MutationDecodeErrorKind> {
    let decoded = ActionPatch::decode(patch)?;
    Ok(Patch {
        target: Target::Id(target),
        if_revision_id: decoded.if_revision_id,
        ops: decoded.ops,
    }
    .into_compiled()?)
}

/// One mutation object.
fn decode(item: &Value) -> Result<Mutation, MutationDecodeErrorKind> {
    let Value::Object(object) = item else {
        return Err(MutationDecodeErrorKind::NotAnObject);
    };
    let mut entries = object.iter();
    let (Some((kind, body)), None) = (entries.next(), entries.next()) else {
        return Err(MutationDecodeErrorKind::KeyCount(object.len()));
    };
    Ok(match kind.as_str() {
        "create" => Mutation::Create(NewDocument::from_client(body.clone())?),
        "createOrReplace" => Mutation::CreateOrReplace(Document::from_client(body.clone())?),
        "createIfNotExists" => Mutation::CreateIfNotExists(Document::from_client(body.clone())?),
        "delete" => Mutation::Delete(delete::read(ValueDeserializer(body))?),
        "patch" => Mutation::Patch(Patch::deserialize(ValueDeserializer(body))?.into_compiled()?),
        _ => return Err(MutationDecodeErrorKind::UnknownKind(kind.clone())),
    })
}
