//! The document bodies create mutations carry, checked when they are
//! built: from a client at the wire edge, or derived by the server from
//! stored documents; and the post-patch `_type` check every written body
//! passes.

use liberty_core::{DocumentId, DocumentIdError, DocumentType, DocumentTypeError, Timestamp};
use liberty_value::{Str, Value};

use crate::depth;

/// A document body with its `_id`, for `createOrReplace` and
/// `createIfNotExists`.
///
/// Built either from a body a client sent ([`Document::from_client`]) or
/// from one the server derived from stored documents ([`Document::new`],
/// such as an action's copy of a draft); the two differ only in their
/// `_createdAt`/`_updatedAt` (see `Times`).
#[derive(Debug, Clone)]
pub struct Document {
    id: DocumentId,
    body: Value,
    times: Times,
}

/// A document body for `create`, whose id may still have to be chosen.
/// Built like a [`Document`]: [`NewDocument::from_client`] or
/// [`NewDocument::new`].
#[derive(Debug, Clone)]
pub struct NewDocument {
    id: NewId,
    body: Value,
    times: Times,
}

/// Whose `_createdAt`/`_updatedAt` a new document's body carries, and so
/// what a create keeps of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Times {
    /// The client's: checked as RFC 3339 strings at the edge, and both
    /// kept on create (D:mutate: "may be
    /// supplied").
    Client,
    /// Copied from a stored document by the server: `_createdAt` is kept
    /// as stored (not re-checked: old seed data must not fail a publish),
    /// `_updatedAt` is never kept (the write's time replaces it, as
    /// Studio's own operations omit it).
    Derived,
}

/// How a `create` names its document.
#[derive(Debug, Clone)]
pub enum NewId {
    /// The `_id` as given.
    Given(DocumentId),
    /// An `_id` ending in `.` (such as `drafts.`): this prefix plus a
    /// generated id.
    Prefix(Str),
    /// No `_id`: a generated id.
    Generated,
}

/// Why a body is not a document a mutation can write.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidDocument {
    /// The body is not a JSON object.
    #[error("document must be an object")]
    NotAnObject,
    /// `_type` is missing or not a non-empty string.
    #[error("document must have a non-empty string _type")]
    MissingType,
    /// `_type` breaks [`DocumentType`]'s rule another way (too long, or
    /// holds U+0000).
    #[error("document {0}")]
    InvalidType(DocumentTypeError),
    /// `_id` is missing where the mutation requires one.
    #[error("document must have an _id")]
    MissingId,
    /// `_id` is not a string.
    #[error("document _id must be a string")]
    IdNotAString,
    /// `_id` (or the id prefix plus a generated id) is not a valid id.
    #[error("invalid document _id: {0}")]
    InvalidId(#[from] DocumentIdError),
    /// The body nests deeper than [`liberty_value::MAX_DEPTH`].
    #[error("document nests deeper than {} levels", liberty_value::MAX_DEPTH)]
    TooDeep,
    /// A given `_createdAt`/`_updatedAt` is not an RFC 3339 timestamp
    /// string (the seed import's rule: [`Timestamp`]'s parser).
    #[error("document {0} must be an RFC 3339 timestamp string")]
    InvalidTimestamp(TimeField),
}

/// A server-managed time field a client may give on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TimeField {
    /// `_createdAt`.
    #[error("_createdAt")]
    CreatedAt,
    /// `_updatedAt`.
    #[error("_updatedAt")]
    UpdatedAt,
}

impl TimeField {
    /// The field's key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::CreatedAt => "_createdAt",
            Self::UpdatedAt => "_updatedAt",
        }
    }
}

impl Document {
    /// A document a client sent: [`Document::new`]'s checks, and
    /// `_createdAt`/`_updatedAt` (where given) must be RFC 3339 strings;
    /// a create keeps both. O(size of `body`).
    pub fn from_client(body: Value) -> Result<Self, InvalidDocument> {
        check_client_times(&body)?;
        Ok(Self {
            times: Times::Client,
            ..Self::new(body)?
        })
    }

    /// A document the server derived from stored ones: an object with a
    /// string `_id` that is a valid document id, a non-empty string
    /// `_type`, nesting at most [`liberty_value::MAX_DEPTH`] levels. A
    /// create keeps its `_createdAt` and stamps `_updatedAt` with the
    /// write's time. O(size of `body`).
    pub fn new(body: Value) -> Result<Self, InvalidDocument> {
        check_shape(&body)?;
        let text = body.get("_id").ok_or(InvalidDocument::MissingId)?;
        let id = text
            .as_str()
            .ok_or(InvalidDocument::IdNotAString)?
            .parse()?;
        Ok(Self {
            id,
            body,
            times: Times::Derived,
        })
    }

    /// The document id.
    pub fn id(&self) -> &DocumentId {
        &self.id
    }

    /// The body as given.
    pub fn body(&self) -> &Value {
        &self.body
    }

    /// Whose timestamps the body carries.
    pub(crate) fn times(&self) -> Times {
        self.times
    }
}

/// A checked document is a valid new document named by its id: no check
/// runs again. O(1).
impl From<Document> for NewDocument {
    fn from(doc: Document) -> Self {
        Self {
            id: NewId::Given(doc.id),
            body: doc.body,
            times: doc.times,
        }
    }
}

impl NewDocument {
    /// A new document a client sent: [`NewDocument::new`]'s checks plus
    /// the client timestamp check of [`Document::from_client`].
    /// O(size of `body`).
    pub fn from_client(body: Value) -> Result<Self, InvalidDocument> {
        check_client_times(&body)?;
        Ok(Self {
            times: Times::Client,
            ..Self::new(body)?
        })
    }

    /// A new document the server derived, checked as [`Document::new`]
    /// does, except that `_id` may be missing (a generated id) or end in
    /// `.` (a prefix for one). O(size of `body`).
    pub fn new(body: Value) -> Result<Self, InvalidDocument> {
        check_shape(&body)?;
        let id = match body.get("_id") {
            None => NewId::Generated,
            Some(text) => {
                let text = text.as_str().ok_or(InvalidDocument::IdNotAString)?;
                match text.strip_suffix('.') {
                    Some(_) => {
                        DocumentId::prefix_variant(text)?;
                        NewId::Prefix(Str::new(text))
                    }
                    None => NewId::Given(text.parse()?),
                }
            }
        };
        Ok(Self {
            id,
            body,
            times: Times::Derived,
        })
    }

    /// How the document is named.
    pub fn id(&self) -> &NewId {
        &self.id
    }

    /// The body as given.
    pub fn body(&self) -> &Value {
        &self.body
    }

    /// Whose timestamps the body carries.
    pub(crate) fn times(&self) -> Times {
        self.times
    }
}

fn check_shape(body: &Value) -> Result<(), InvalidDocument> {
    if body.as_object().is_none() {
        return Err(InvalidDocument::NotAnObject);
    }
    check_type(body)?;
    if depth::exceeds(body, liberty_value::MAX_DEPTH) {
        return Err(InvalidDocument::TooDeep);
    }
    Ok(())
}

/// Fails unless the `_createdAt`/`_updatedAt` a client gave (where it gave
/// one) are RFC 3339 strings ([`Timestamp`]'s parser, the seed import's
/// rule). O(1) for the lookups plus the two parses.
fn check_client_times(body: &Value) -> Result<(), InvalidDocument> {
    for field in [TimeField::CreatedAt, TimeField::UpdatedAt] {
        let Some(value) = body.get(field.key()) else {
            continue;
        };
        let parsed = value.as_str().map(str::parse::<Timestamp>);
        if !matches!(parsed, Some(Ok(_))) {
            return Err(InvalidDocument::InvalidTimestamp(field));
        }
    }
    Ok(())
}

/// Fails unless `body` has a string `_type` that [`DocumentType`] accepts:
/// every document written, created or patched, has one. An empty one is
/// none (`@sanity/client`'s `!doc._type`). O(1) for an indexed object,
/// O(k) for a small one, plus O(len) for the rule.
pub(crate) fn check_type(body: &Value) -> Result<(), InvalidDocument> {
    let kind = body
        .get("_type")
        .and_then(Value::as_str)
        .ok_or(InvalidDocument::MissingType)?;
    DocumentType::check(kind).map_err(|error| match error {
        DocumentTypeError::Empty => InvalidDocument::MissingType,
        other => InvalidDocument::InvalidType(other),
    })
}
