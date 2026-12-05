//! Pure planner for `POST /collaboration/comments` (top-level comments,
//! field comments, inline anchored comments, and replies).

use liberty_value::{Array, Object, Value};

use super::anchor::resolve_portable_text_anchor;
use super::error::CommentError;
use super::model::{
    COMMENT_TYPE, CommentId, CommentStatus, PortableTextAnchor, StoredComment, target_document_ref,
};

/// Target fields for creating a top-level comment.
#[derive(Debug, Clone)]
pub struct CommentTargetCreateInput {
    /// Target document id (published, draft, or version).
    pub document_id: String,
    /// Target document `_type`.
    pub document_type: String,
    /// Optional target document `_rev`.
    pub document_revision_id: Option<String>,
    /// Optional field path (required when `anchor` is `Some`).
    pub path: Option<String>,
    /// Optional Portable Text inline anchor.
    pub anchor: Option<PortableTextAnchor>,
}

/// Validated input for creating a comment (top-level or reply).
#[derive(Debug, Clone)]
pub struct CommentCreateInput {
    /// Optional explicit comment `_id`.
    pub id: Option<CommentId>,
    /// Portable Text blocks forming the message.
    pub message: Vec<Value>,
    /// Optional metadata map stored on the comment.
    pub context: Option<Object>,
    /// Target document (top-level only).
    pub target: Option<CommentTargetCreateInput>,
    /// Optional thread id (top-level only).
    pub thread_id: Option<String>,
    /// Parent comment id (reply only).
    pub parent_comment_id: Option<String>,
}

struct ResolvedCreate {
    target: Value,
    status: CommentStatus,
    thread_id: String,
    parent_id: Option<String>,
    content_snapshot: Option<Value>,
}

/// Plans `POST /collaboration/comments` as one atomic `create` mutation.
pub fn plan_create(
    input: CommentCreateInput,
    author_id: &str,
    resource_prefix: &str,
    generated_id: &str,
    generated_thread_id: &str,
    parent: Option<&StoredComment>,
    source_doc: Option<&Value>,
) -> Result<Array, CommentError> {
    let comment_id = input
        .id
        .map_or_else(|| generated_id.to_owned(), |id| id.to_string());
    let resolved = resolve_create_scope(
        input.target,
        input.parent_comment_id,
        input.thread_id,
        resource_prefix,
        generated_thread_id,
        parent,
        source_doc,
    )?;

    let mut sys = Object::new();
    sys.insert("createdBy", Value::String(author_id.into()));

    let mut doc = Object::new();
    doc.insert("_id", Value::String(comment_id.into()));
    doc.insert("_type", Value::String(COMMENT_TYPE.into()));
    doc.insert("_system", Value::Object(sys));
    doc.insert("threadId", Value::String(resolved.thread_id.into()));
    if let Some(pid) = resolved.parent_id {
        doc.insert("parentCommentId", Value::String(pid.into()));
    }
    doc.insert("message", Value::Array(Array::from(input.message)));
    doc.insert("reactions", Value::Array(Array::from(Vec::<Value>::new())));
    if let Some(ctx) = input.context {
        doc.insert("context", Value::Object(ctx));
    }
    doc.insert("target", resolved.target);
    if let Some(snapshot) = resolved.content_snapshot {
        doc.insert("contentSnapshot", snapshot);
    }
    doc.insert("status", Value::String(resolved.status.as_str().into()));

    let mut op = Object::new();
    op.insert("create", Value::Object(doc));
    Ok(Array::from(vec![Value::Object(op)]))
}

fn resolve_create_scope(
    target: Option<CommentTargetCreateInput>,
    parent_comment_id: Option<String>,
    thread_id: Option<String>,
    resource_prefix: &str,
    generated_thread_id: &str,
    parent: Option<&StoredComment>,
    source_doc: Option<&Value>,
) -> Result<ResolvedCreate, CommentError> {
    match (target, parent_comment_id) {
        (Some(_), Some(_)) => Err(CommentError::InvalidInput(
            "cannot specify both target and parentCommentId".to_owned(),
        )),
        (None, None) => Err(CommentError::InvalidInput(
            "either target or parentCommentId is required".to_owned(),
        )),
        (None, Some(pid)) => {
            if thread_id.is_some() {
                return Err(CommentError::InvalidInput(
                    "threadId cannot be specified when creating a reply".to_owned(),
                ));
            }
            let parent = parent.ok_or_else(|| CommentError::ParentNotFound(pid.clone()))?;
            if parent.parent_comment_id.is_some() {
                return Err(CommentError::ReplyToReply);
            }
            let inherited = parent
                .thread_id
                .clone()
                .unwrap_or_else(|| parent.id.clone());
            Ok(ResolvedCreate {
                target: parent.target.clone(),
                status: parent.status,
                thread_id: inherited,
                parent_id: Some(pid),
                content_snapshot: None,
            })
        }
        (Some(target_in), None) => {
            let (target_val, content_snapshot) =
                build_target(target_in, resource_prefix, source_doc)?;
            let thread_id = thread_id
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| generated_thread_id.to_owned());
            Ok(ResolvedCreate {
                target: target_val,
                status: CommentStatus::Open,
                thread_id,
                parent_id: None,
                content_snapshot,
            })
        }
    }
}

fn build_target(
    input: CommentTargetCreateInput,
    resource_prefix: &str,
    source_doc: Option<&Value>,
) -> Result<(Value, Option<Value>), CommentError> {
    if input.document_type.is_empty() {
        return Err(CommentError::InvalidInput(
            "target.documentType must not be empty".to_owned(),
        ));
    }
    let gdr = target_document_ref(resource_prefix, &input.document_id)?;
    let (path_val, snapshot) = match (input.path, input.anchor) {
        (None, Some(_)) => return Err(CommentError::MissingFieldPath),
        (None, None) => (None, None),
        (Some(field), None) => {
            let mut path_obj = Object::new();
            path_obj.insert("field", Value::String(field.into()));
            (Some(Value::Object(path_obj)), None)
        }
        (Some(field), Some(anchor)) => {
            let resolved = resolve_portable_text_anchor(&anchor, &field, source_doc)?;
            let mut path_obj = Object::new();
            path_obj.insert("field", Value::String(field.into()));
            path_obj.insert("selection", resolved.selection);
            (
                Some(Value::Object(path_obj)),
                Some(resolved.content_snapshot),
            )
        }
    };

    let mut doc_ref = Object::new();
    doc_ref.insert("_ref", Value::String(gdr.into()));
    doc_ref.insert("_type", Value::String("globalDocumentReference".into()));
    doc_ref.insert("_weak", Value::Bool(true));

    let mut target = Object::new();
    target.insert("document", Value::Object(doc_ref));
    target.insert("documentType", Value::String(input.document_type.into()));
    target.insert("sourceDocumentId", Value::String(input.document_id.into()));
    if let Some(rev) = input.document_revision_id {
        target.insert("documentRevisionId", Value::String(rev.into()));
    }
    if let Some(path) = path_val {
        target.insert("path", path);
    }
    Ok((Value::Object(target), snapshot))
}
