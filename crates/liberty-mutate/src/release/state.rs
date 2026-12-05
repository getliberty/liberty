//! Release lifecycle state transitions.
//!
//! [`TRANSITIONS`] is the single source of truth for the allowed
//! `ReleaseState × ReleaseActionKind` transitions on an existing release.

use liberty_core::{DocumentId, ReleaseId, ReleaseState};
use liberty_value::{Object, Value};

use super::error::ReleaseError;
use crate::ReleaseActionKind;

/// Outcome of a permitted transition in [`TRANSITIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransitionTarget {
    /// Transition the release document to this lifecycle state.
    State(ReleaseState),
    /// Delete the release document (no subsequent state).
    Delete,
    /// Import handles existence via `ReleaseIfExists` after the transient guard.
    Import,
}

/// Single source of truth for allowed `(ReleaseState, ReleaseActionKind)`
/// transitions on an existing release.
///
/// Transient states (`Scheduling`, `Unscheduling`, `Publishing`, `Archiving`,
/// `Unarchiving`) intentionally have no entries and reject every action.
/// `Create` requires an absent release (`None`); `Import` is checked after the
/// transient-state guard and resolved by `ReleaseIfExists`.
pub(crate) const TRANSITIONS: &[(ReleaseState, ReleaseActionKind, TransitionTarget)] = &[
    // OQ-27 (oracle `release-lifecycle`): the hosted API allows metadata
    // edits while active, scheduled and archived, keeping the state.
    (
        ReleaseState::Active,
        ReleaseActionKind::Edit,
        TransitionTarget::State(ReleaseState::Active),
    ),
    (
        ReleaseState::Scheduled,
        ReleaseActionKind::Edit,
        TransitionTarget::State(ReleaseState::Scheduled),
    ),
    (
        ReleaseState::Archived,
        ReleaseActionKind::Edit,
        TransitionTarget::State(ReleaseState::Archived),
    ),
    (
        ReleaseState::Active,
        ReleaseActionKind::Schedule,
        TransitionTarget::State(ReleaseState::Scheduled),
    ),
    (
        ReleaseState::Active,
        ReleaseActionKind::Publish,
        TransitionTarget::State(ReleaseState::Published),
    ),
    (
        ReleaseState::Active,
        ReleaseActionKind::Archive,
        TransitionTarget::State(ReleaseState::Archived),
    ),
    (
        ReleaseState::Scheduled,
        ReleaseActionKind::Unschedule,
        TransitionTarget::State(ReleaseState::Active),
    ),
    (
        ReleaseState::Scheduled,
        ReleaseActionKind::Publish,
        TransitionTarget::State(ReleaseState::Published),
    ),
    (
        ReleaseState::Archived,
        ReleaseActionKind::Unarchive,
        TransitionTarget::State(ReleaseState::Active),
    ),
    (
        ReleaseState::Archived,
        ReleaseActionKind::Delete,
        TransitionTarget::Delete,
    ),
    (
        ReleaseState::Published,
        ReleaseActionKind::Delete,
        TransitionTarget::Delete,
    ),
];

/// Checks whether `action` on `release` is permitted from `from` and
/// returns its [`TransitionTarget`]. O(|TRANSITIONS|) = O(1).
pub(crate) fn check_transition(
    release: &ReleaseId,
    from: Option<ReleaseState>,
    action: ReleaseActionKind,
) -> Result<TransitionTarget, ReleaseError> {
    let refused = |from| ReleaseError::InvalidTransition {
        release: release.clone(),
        from,
        action,
    };
    if let Some(state) = from
        && state.is_transient()
    {
        return Err(refused(state));
    }

    match (from, action) {
        (None, ReleaseActionKind::Create) => Ok(TransitionTarget::State(ReleaseState::Active)),
        (Some(_), ReleaseActionKind::Create) => Err(ReleaseError::AlreadyExists {
            release: release.clone(),
        }),
        (_, ReleaseActionKind::Import) => Ok(TransitionTarget::Import),
        (None, _) => Err(ReleaseError::NotFound {
            release: release.clone(),
        }),
        (Some(state), action) => TRANSITIONS
            .iter()
            .find_map(|&(s, a, target)| (s == state && a == action).then_some(target))
            .ok_or_else(|| refused(state)),
    }
}

/// Parses a `state` string into [`ReleaseState`] using [`ReleaseState::ALL`]
/// as the single source of truth for state spellings. O(`ReleaseState::ALL.len()`) = O(1).
pub(crate) fn parse_state_str(text: &str) -> Option<ReleaseState> {
    ReleaseState::ALL
        .into_iter()
        .find(|state| state.as_str() == text)
}

/// Reads and validates the `state` field of a stored release document. O(1).
pub(crate) fn read_release_state(
    body: &Value,
    id: &DocumentId,
) -> Result<ReleaseState, ReleaseError> {
    let Some(object) = body.as_object() else {
        return Err(ReleaseError::InvalidData {
            message: format!("release document {id} is not an object"),
        });
    };
    let Some(state_str) = object.get("state").and_then(Value::as_str) else {
        return Err(ReleaseError::InvalidData {
            message: format!("release document {id} is missing string field `state`"),
        });
    };
    parse_state_str(state_str).ok_or_else(|| ReleaseError::InvalidData {
        message: format!("release document {id} has unknown state {state_str:?}"),
    })
}

/// Reads and validates the `state` field of an imported release document,
/// rejecting missing, unknown, or transient states. O(1).
pub(crate) fn parse_import_state(object: &Object) -> Result<ReleaseState, ReleaseError> {
    let Some(text) = object.get("state").and_then(Value::as_str) else {
        return Err(ReleaseError::InvalidData {
            message: "imported release document must have a string `state`".to_owned(),
        });
    };
    let state = parse_state_str(text).ok_or_else(|| ReleaseError::InvalidData {
        message: format!("imported release has unknown state {text:?}"),
    })?;
    if state.is_transient() {
        return Err(ReleaseError::InvalidData {
            message: format!("cannot import a release in transient state `{state}`"),
        });
    }
    Ok(state)
}
