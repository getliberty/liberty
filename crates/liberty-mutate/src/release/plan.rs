//! Entry point of the pure release planner: [`plan_release`].

use liberty_core::{DocumentId, ReleaseId, ReleaseState, Rev, Timestamp};
use liberty_value::{Str, Value};

use super::error::ReleaseError;
use super::metadata::{
    build_created_release_doc, build_release_patch, plan_import, validate_metadata_patch,
};
use super::model::{ReleaseAction, ReleasePlan, ReleaseView, ScheduleChange};
use super::state::{TransitionTarget, check_transition, read_release_state};
use super::versions::{
    extract_final_document_states, plan_archive_versions, plan_publish_versions,
};
use crate::{
    CompiledPatch, Delete, DeleteHistory, InvalidDocument, Mutation, RevisionMismatch,
    StoredDocument, Target,
};

/// Pre-validated inputs for one [`plan_release`] call.
struct PlanCtx<'a> {
    release: &'a ReleaseId,
    doc_id: DocumentId,
    view: ReleaseView<'a>,
    current: Option<ReleaseState>,
    target: TransitionTarget,
    if_rev: Option<&'a Rev>,
    now: Timestamp,
}

impl<'a> PlanCtx<'a> {
    fn next_state(&self) -> Result<ReleaseState, ReleaseError> {
        match self.target {
            TransitionTarget::State(next) => Ok(next),
            TransitionTarget::Delete | TransitionTarget::Import => {
                self.current.ok_or_else(|| self.not_found())
            }
        }
    }

    fn release_doc(&self) -> Result<&'a StoredDocument, ReleaseError> {
        self.view.release.ok_or_else(|| self.not_found())
    }

    fn not_found(&self) -> ReleaseError {
        ReleaseError::NotFound {
            release: self.release.clone(),
        }
    }
}

/// Plans `action` against the release snapshot `view` at `now`, without I/O.
///
/// Validates the lifecycle transition against the release transition table,
/// enforces `ifRevisionID` and metadata path bounds, and returns the exact
/// [`Mutation`]s, resulting [`ReleaseState`], [`ScheduleChange`], and any
/// history revisions `unarchive` requires.
///
/// Cost: O(total nodes in `view.versions` + steps in any edit patch).
pub fn plan_release(
    action: &ReleaseAction,
    view: ReleaseView<'_>,
    now: Timestamp,
) -> Result<ReleasePlan, ReleaseError> {
    let doc_id = release_document_id(action.release_id())?;
    let current = view
        .release
        .map(|doc| read_release_state(&doc.body, &doc_id))
        .transpose()?;
    let target = check_transition(action.release_id(), current, action.kind())?;
    let if_rev = action.if_revision();
    if let Some(doc) = view.release {
        check_revision(&doc_id, doc, if_rev)?;
    }
    let ctx = PlanCtx {
        release: action.release_id(),
        doc_id,
        view,
        current,
        target,
        if_rev,
        now,
    };

    match action {
        ReleaseAction::Create { release, metadata } => {
            plan_create(&ctx, release, metadata.as_ref())
        }
        ReleaseAction::Edit { patch, .. } => plan_edit(ctx, patch),
        ReleaseAction::Publish { release, .. } => plan_publish(ctx, release),
        ReleaseAction::Schedule {
            release,
            publish_at,
        } => plan_schedule(ctx, release, *publish_at),
        ReleaseAction::Unschedule { .. } => plan_unschedule(ctx),
        ReleaseAction::Archive { release, .. } => plan_archive(ctx, release),
        ReleaseAction::Unarchive { release, .. } => plan_unarchive(ctx, release),
        ReleaseAction::Delete { .. } => plan_delete(ctx),
        ReleaseAction::Import {
            release,
            document,
            if_exists,
        } => plan_import(release, &ctx.doc_id, document, *if_exists, ctx.current),
    }
}

fn plan_create(
    ctx: &PlanCtx<'_>,
    release: &ReleaseId,
    metadata: Option<&Value>,
) -> Result<ReleasePlan, ReleaseError> {
    let new_doc = build_created_release_doc(release, &ctx.doc_id, metadata)?;
    Ok(plan_simple(
        vec![Mutation::Create(new_doc)],
        ctx.next_state()?,
        ScheduleChange::Keep,
    ))
}

fn plan_edit(ctx: PlanCtx<'_>, patch: &CompiledPatch) -> Result<ReleasePlan, ReleaseError> {
    let release_doc = ctx.release_doc()?;
    check_revision(&ctx.doc_id, release_doc, patch.if_revision_id())?;
    validate_metadata_patch(patch)?;
    let effective_rev = ctx.if_rev.or_else(|| patch.if_revision_id()).cloned();
    let state = ctx.next_state()?;
    let compiled = patch.retarget(ctx.doc_id, effective_rev);
    Ok(plan_simple(
        vec![Mutation::Patch(compiled)],
        state,
        ScheduleChange::Keep,
    ))
}

fn plan_publish(ctx: PlanCtx<'_>, release: &ReleaseId) -> Result<ReleasePlan, ReleaseError> {
    let schedule = if ctx.current == Some(ReleaseState::Scheduled) {
        ScheduleChange::Clear
    } else {
        ScheduleChange::Keep
    };
    plan_publish_effect(ctx, release, schedule)
}

fn plan_publish_effect(
    ctx: PlanCtx<'_>,
    release: &ReleaseId,
    schedule: ScheduleChange,
) -> Result<ReleasePlan, ReleaseError> {
    let (mut mutations, final_states) = plan_publish_versions(release, ctx.view.versions, ctx.now)?;
    let patch = build_release_patch(
        ctx.doc_id,
        ctx.if_rev.cloned(),
        vec![
            (
                Str::from("state"),
                Value::from(ReleaseState::Published.as_str()),
            ),
            (
                Str::from("publishedAt"),
                Value::from(ctx.now.document_text()),
            ),
            (Str::from("finalDocumentStates"), final_states),
        ],
        vec!["error".to_owned()],
    )?;
    mutations.push(patch);
    Ok(plan_simple(mutations, ReleaseState::Published, schedule))
}

fn plan_schedule(
    ctx: PlanCtx<'_>,
    release: &ReleaseId,
    publish_at: Timestamp,
) -> Result<ReleasePlan, ReleaseError> {
    if publish_at <= ctx.now {
        return plan_publish_effect(ctx, release, ScheduleChange::Clear);
    }
    let patch = build_release_patch(
        ctx.doc_id,
        None,
        vec![
            (
                Str::from("state"),
                Value::from(ReleaseState::Scheduled.as_str()),
            ),
            (
                Str::from("publishAt"),
                Value::from(publish_at.document_text()),
            ),
        ],
        vec!["error".to_owned()],
    )?;
    Ok(plan_simple(
        vec![patch],
        ReleaseState::Scheduled,
        ScheduleChange::Set(publish_at),
    ))
}

fn plan_unschedule(ctx: PlanCtx<'_>) -> Result<ReleasePlan, ReleaseError> {
    let next = ctx.next_state()?;
    let patch = build_release_patch(
        ctx.doc_id,
        ctx.if_rev.cloned(),
        vec![(Str::from("state"), Value::from(next.as_str()))],
        vec!["publishAt".to_owned(), "error".to_owned()],
    )?;
    Ok(plan_simple(vec![patch], next, ScheduleChange::Clear))
}

fn plan_archive(ctx: PlanCtx<'_>, release: &ReleaseId) -> Result<ReleasePlan, ReleaseError> {
    let (mut mutations, final_states) = plan_archive_versions(release, ctx.view.versions)?;
    let patch = build_release_patch(
        ctx.doc_id,
        ctx.if_rev.cloned(),
        vec![
            (
                Str::from("state"),
                Value::from(ReleaseState::Archived.as_str()),
            ),
            (Str::from("finalDocumentStates"), final_states),
        ],
        vec!["publishAt".to_owned(), "error".to_owned()],
    )?;
    mutations.push(patch);
    Ok(plan_simple(
        mutations,
        ReleaseState::Archived,
        ScheduleChange::Keep,
    ))
}

fn plan_unarchive(ctx: PlanCtx<'_>, release: &ReleaseId) -> Result<ReleasePlan, ReleaseError> {
    let needs_history = extract_final_document_states(release, ctx.release_doc()?)?;
    let patch = build_release_patch(
        ctx.doc_id,
        ctx.if_rev.cloned(),
        vec![(
            Str::from("state"),
            Value::from(ReleaseState::Active.as_str()),
        )],
        vec!["finalDocumentStates".to_owned(), "error".to_owned()],
    )?;
    Ok(ReleasePlan {
        mutations: vec![patch],
        state: ReleaseState::Active,
        schedule: ScheduleChange::Keep,
        needs_history,
    })
}

fn plan_delete(ctx: PlanCtx<'_>) -> Result<ReleasePlan, ReleaseError> {
    let state = ctx.next_state()?;
    let delete = Mutation::Delete(Delete {
        target: Target::Id(ctx.doc_id),
        if_revision_id: ctx.if_rev.cloned(),
        history: DeleteHistory::Keep,
    });
    Ok(plan_simple(vec![delete], state, ScheduleChange::Keep))
}

fn plan_simple(
    mutations: Vec<Mutation>,
    state: ReleaseState,
    schedule: ScheduleChange,
) -> ReleasePlan {
    ReleasePlan {
        mutations,
        state,
        schedule,
        needs_history: Vec::new(),
    }
}

fn release_document_id(release: &ReleaseId) -> Result<DocumentId, ReleaseError> {
    release
        .document_id()
        .map_err(|err| ReleaseError::InvalidDocument(InvalidDocument::InvalidId(err)))
}

/// `doc` (the release document `id`) is at `expected`, when one is named.
fn check_revision(
    id: &DocumentId,
    doc: &StoredDocument,
    expected: Option<&Rev>,
) -> Result<(), ReleaseError> {
    RevisionMismatch::check(Some(&doc.rev), expected).map_err(|mismatch| {
        ReleaseError::RevisionMismatch {
            id: id.clone(),
            mismatch,
        }
    })
}
