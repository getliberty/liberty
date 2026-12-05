//! Pure planners for `PATCH`, `DELETE`, and reaction mutations on existing
//! Comments v2 documents, emitting revision-guarded atomic transactions.

use liberty_value::{Array, Object, Value};

use super::anchor::resolve_portable_text_anchor;
use super::error::CommentError;
use super::model::{AnchorUpdate, CommentStatus, ResolvedAnchor, StoredComment};
use super::reaction::ReactionShortName;

/// Validated input for updating an existing comment (`PATCH`).
#[derive(Debug, Clone)]
pub struct CommentUpdateInput {
    /// Replacement message blocks (also sets `lastEditedAt`).
    pub message: Option<Vec<Value>>,
    /// New thread status (cascades to replies).
    pub status: Option<CommentStatus>,
    /// Inline anchor update (cascades to replies).
    pub anchor: AnchorUpdate,
}

/// Plans `PATCH /collaboration/comments/{id}` as one atomic transaction of
/// revision-guarded `patch` mutations across `comment` and (for `status` /
/// `anchor` updates) all `replies`.
pub fn plan_update(
    comment: &StoredComment,
    replies: &[StoredComment],
    input: CommentUpdateInput,
    now_rfc3339: &str,
    source_doc: Option<&Value>,
) -> Result<Array, CommentError> {
    let cascades = input.status.is_some() || !matches!(input.anchor, AnchorUpdate::Keep);
    if input.message.is_none() && !cascades {
        return Err(CommentError::InvalidInput(
            "at least one of message, status, or anchor must be provided".to_owned(),
        ));
    }
    if comment.parent_comment_id.is_some() && cascades {
        return Err(CommentError::InvalidInput(
            "cannot update status or anchor on a reply; update the parent comment instead"
                .to_owned(),
        ));
    }
    let resolved_anchor = match &input.anchor {
        AnchorUpdate::Keep | AnchorUpdate::Clear => None,
        AnchorUpdate::Set(anchor) => {
            let field = comment
                .path_field
                .as_deref()
                .ok_or(CommentError::MissingFieldPath)?;
            Some(resolve_portable_text_anchor(anchor, field, source_doc)?)
        }
    };

    let mut mutations = Vec::with_capacity(1 + replies.len());
    mutations.push(build_update_patch(
        comment,
        input.message,
        input.status,
        &input.anchor,
        resolved_anchor.as_ref(),
        now_rfc3339,
    ));

    if cascades {
        for reply in replies {
            mutations.push(build_update_patch(
                reply,
                None,
                input.status,
                &input.anchor,
                resolved_anchor.as_ref(),
                now_rfc3339,
            ));
        }
    }
    Ok(Array::from(mutations))
}

/// Plans `DELETE /collaboration/comments/{id}` as one atomic transaction of
/// revision-guarded `delete` mutations covering `comment` and all `replies`.
pub fn plan_delete(comment: &StoredComment, replies: &[StoredComment]) -> Array {
    let mut mutations = Vec::with_capacity(1 + replies.len());
    mutations.push(build_delete_op(&comment.id, &comment.rev));
    for reply in replies {
        mutations.push(build_delete_op(&reply.id, &reply.rev));
    }
    Array::from(mutations)
}

/// Plans `POST /collaboration/comments/{id}/reactions`: idempotently replaces
/// any existing reaction by `(user_id, short_name)` and appends the updated one.
pub fn plan_add_reaction(
    comment: &StoredComment,
    user_id: &str,
    short_name: ReactionShortName,
    now_rfc3339: &str,
) -> Array {
    let mut next: Vec<Value> = comment
        .reactions
        .iter()
        .filter(|r| !is_user_reaction(r, user_id, short_name))
        .cloned()
        .collect();
    let mut reaction = Object::new();
    reaction.insert(
        "_key",
        Value::String(short_name.reaction_key(user_id).into()),
    );
    reaction.insert("shortName", Value::String(short_name.as_str().into()));
    reaction.insert("userId", Value::String(user_id.into()));
    reaction.insert("addedAt", Value::String(now_rfc3339.into()));
    next.push(Value::Object(reaction));
    patch_reactions(comment, next)
}

/// Plans `DELETE /collaboration/comments/{id}/reactions/{shortName}`: removes
/// any reaction matching `(user_id, short_name)`.
pub fn plan_remove_reaction(
    comment: &StoredComment,
    user_id: &str,
    short_name: ReactionShortName,
) -> Array {
    let next: Vec<Value> = comment
        .reactions
        .iter()
        .filter(|r| !is_user_reaction(r, user_id, short_name))
        .cloned()
        .collect();
    patch_reactions(comment, next)
}

fn build_update_patch(
    doc: &StoredComment,
    message: Option<Vec<Value>>,
    status: Option<CommentStatus>,
    anchor_update: &AnchorUpdate,
    resolved: Option<&ResolvedAnchor>,
    now_rfc3339: &str,
) -> Value {
    let mut set = Object::new();
    let mut unset: Vec<Value> = Vec::new();
    if let Some(msg) = message {
        set.insert("message", Value::Array(Array::from(msg)));
        set.insert("lastEditedAt", Value::String(now_rfc3339.into()));
    }
    if let Some(st) = status {
        set.insert("status", Value::String(st.as_str().into()));
    }
    match (anchor_update, resolved) {
        (AnchorUpdate::Set(_), Some(res)) => {
            set.insert("target.path.selection", res.selection.clone());
            set.insert("contentSnapshot", res.content_snapshot.clone());
        }
        (AnchorUpdate::Clear, _) => {
            unset.push(Value::String("target.path.selection".into()));
            unset.push(Value::String("contentSnapshot".into()));
        }
        (AnchorUpdate::Keep, _) | (AnchorUpdate::Set(_), None) => {}
    }

    let mut patch = Object::new();
    patch.insert("id", Value::String(doc.id.as_str().into()));
    patch.insert("ifRevisionID", Value::String(doc.rev.as_str().into()));
    if !set.is_empty() {
        patch.insert("set", Value::Object(set));
    }
    if !unset.is_empty() {
        patch.insert("unset", Value::Array(Array::from(unset)));
    }
    let mut op = Object::new();
    op.insert("patch", Value::Object(patch));
    Value::Object(op)
}

fn build_delete_op(id: &str, rev: &str) -> Value {
    let mut del = Object::new();
    del.insert("id", Value::String(id.into()));
    del.insert("ifRevisionID", Value::String(rev.into()));
    let mut op = Object::new();
    op.insert("delete", Value::Object(del));
    Value::Object(op)
}

fn is_user_reaction(reaction: &Value, user_id: &str, short_name: ReactionShortName) -> bool {
    reaction.get("userId").and_then(Value::as_str) == Some(user_id)
        && reaction.get("shortName").and_then(Value::as_str) == Some(short_name.as_str())
}

fn patch_reactions(comment: &StoredComment, reactions: Vec<Value>) -> Array {
    let mut set = Object::new();
    set.insert("reactions", Value::Array(Array::from(reactions)));
    let mut patch = Object::new();
    patch.insert("id", Value::String(comment.id.as_str().into()));
    patch.insert("ifRevisionID", Value::String(comment.rev.as_str().into()));
    patch.insert("set", Value::Object(set));
    let mut op = Object::new();
    op.insert("patch", Value::Object(patch));
    Array::from(vec![Value::Object(op)])
}
