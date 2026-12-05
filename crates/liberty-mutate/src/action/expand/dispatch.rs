//! The entry point and the table from action to behaviour.

use crate::TxnContext;
use crate::action::error::IdField;
use crate::action::expand::{create, delete, edit, publish, unpublish};
use crate::action::expansion::Expansion;
use crate::action::model::{Action, IfExists, VersionAction, VersionCreate};
use crate::action::view::{ActionSource, Outcome, View};

/// Expands `actions`, in order, into the mutations of the transaction
/// `ctx` describes: the list [`crate::plan_transaction`] then plans with
/// the same `ctx`, and listeners show, with the action each came from.
/// Each action sees what the earlier ones wrote, and a revision written
/// earlier in the request is `ctx.transaction`. The first action that
/// cannot be carried out fails the request, with its index.
///
/// O(actions + documents touched): one family listing for the deletes and
/// one [`crate::TxnSource::document`] read per other id, O(1) work per
/// action beyond its documents, bodies held as O(1) clones. A body written
/// under another id rebuilds only its top-level object and is checked as a
/// document (one read-only walk); publishing also walks the body once to
/// strengthen marked references. An edit's patch is compiled once and
/// applied here (under `ctx.semantics`) only if a later action of the same
/// request reads the document it patched.
///
/// Expansion reads `ctx.transaction` and `ctx.semantics`, never
/// `ctx.now`: a re-plan of the same snapshot at another time (the
/// per-document clock clamp) reuses the returned [`Expansion`]. A new
/// snapshot needs a new expansion.
pub fn expand_actions<S: ActionSource>(
    actions: &[Action],
    source: &mut S,
    ctx: &TxnContext<'_>,
) -> Outcome<Expansion, S> {
    let mut view = View::load(source, ctx.transaction, ctx.semantics, actions)?;
    let mut ends = Vec::with_capacity(actions.len());
    for (index, action) in actions.iter().enumerate() {
        expand(&mut view, index, action)?;
        ends.push(view.emitted());
    }
    Ok(Expansion::new(view.finish(), ends))
}

/// Expands action `index` into mutations on `view`.
fn expand<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    action: &Action,
) -> Outcome<(), S> {
    match action {
        Action::Create {
            published,
            document,
            if_exists,
        } => create::create(
            view,
            index,
            IdField::AttributesId,
            published,
            document,
            *if_exists,
        ),
        Action::ReplaceDraft {
            published,
            document,
        } => create::replace_draft(view, index, published, document),
        Action::Edit {
            target,
            published,
            patch,
        } => edit::edit(view, index, target, published, patch),
        Action::Publish {
            source,
            published,
            if_source_revision,
            if_published_revision,
        } => publish::publish(
            view,
            index,
            source,
            published,
            if_source_revision.as_ref(),
            if_published_revision.as_ref(),
        ),
        Action::Unpublish { draft, published } => {
            unpublish::unpublish(view, index, draft, published)
        }
        Action::Delete {
            published,
            include_drafts,
            history,
        } => delete::delete(view, index, published, include_drafts, *history),
        Action::Discard {
            target,
            history,
            if_revision,
        } => {
            let rev = if_revision.as_ref();
            delete::discard(view, index, IdField::DraftId, target, *history, rev)
        }
        Action::Version(action) => expand_version(view, index, action),
    }
}

/// Expands version action `index` into mutations on `view`.
fn expand_version<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    action: &VersionAction,
) -> Outcome<(), S> {
    match action {
        VersionAction::Create(VersionCreate::Document {
            published,
            document,
        }) => create::create(
            view,
            index,
            IdField::DocumentId,
            published,
            document,
            IfExists::Fail,
        ),
        VersionAction::Create(VersionCreate::Copy {
            published,
            base,
            version,
            if_base_revision,
        }) => create::copy(
            view,
            index,
            published,
            base,
            version,
            if_base_revision.as_ref(),
        ),
        VersionAction::Discard {
            version,
            history,
            if_revision,
        } => delete::discard(
            view,
            index,
            IdField::VersionId,
            version,
            *history,
            if_revision.as_ref(),
        ),
        VersionAction::Replace { document } => create::version_replace(view, index, document),
        VersionAction::Unpublish { version, published } => {
            unpublish::version_unpublish(view, index, version, published)
        }
    }
}
