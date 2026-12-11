//! Shared input parsing and validation for organization, project and dataset
//! commands: tri-state patch fields (`present`), trimmed display names,
//! organization slugs, and user-creator extraction.

use std::future::Future;

use liberty_core::{ManagementLimits, UserId};
use serde::Deserialize;

use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command;
use crate::error::{Result, ValidationError};
use crate::principal::Principal;
use crate::service::{Applied, Call, ManageTx, Shape};

/// A metadata update on an organization or project: shares the `Handler`
/// wiring (`subject` from target, `plan` from changed fields, `apply` through
/// [`Updating`]).
pub(crate) trait MetadataUpdate: Command {
    /// Audit fields identifying the target before the update.
    fn before(&self) -> Fields;

    /// Audit fields describing what changed (never free text).
    fn after(&self) -> Fields;

    /// Applies the update inside `tx`.
    fn apply_update(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Self::Output>> + Send;
}

/// The [`Shape`] of a [`MetadataUpdate`].
pub(crate) struct Updating;

impl<C: MetadataUpdate> Shape<C> for Updating {
    fn subject(command: &C) -> Subject {
        command.target().into()
    }

    fn plan(command: &C) -> Result<Change> {
        Ok(Change::updated(command.before(), command.after()))
    }

    async fn apply(command: C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<C::Output>> {
        let change = Self::plan(&command)?;
        let output = command.apply_update(call, tx).await?;
        Ok(Applied { output, change })
    }
}

/// A field that is present, `null` included: `Some(None)` for `null`, so an
/// absent field (the serde default) stays `None`.
pub(super) fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Validates a display name: trims surrounding spaces, rejects blank strings
/// and strings longer than `max` characters. Never echoes the input value.
pub(super) fn checked_name<'a>(
    raw: &'a str,
    field: &'static str,
    max: usize,
) -> std::result::Result<&'a str, ValidationError> {
    let name = raw.trim();
    let refused = |reason: String| ValidationError::Field { field, reason };
    if name.is_empty() {
        return Err(refused("must not be empty".to_owned()));
    }
    if name.chars().count() > max {
        return Err(refused(format!("must be at most {max} characters")));
    }
    Ok(name)
}

/// JSON Schema pattern for an organization URL slug (`checked_slug`).
pub(super) const SLUG_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

/// Validates an organization URL slug against Postgres's `organizations_slug_check`
/// (`^[a-z0-9]+(-[a-z0-9]+)*$`) and [`ManagementLimits::MAX_ORGANIZATION_SLUG_CHARS`].
/// Never echoes the input value.
pub(super) fn checked_slug<'a>(
    raw: &'a str,
    field: &'static str,
) -> std::result::Result<&'a str, ValidationError> {
    let refused = |reason: String| ValidationError::Field { field, reason };
    if raw.is_empty() {
        return Err(refused("must not be empty".to_owned()));
    }
    let max = ManagementLimits::MAX_ORGANIZATION_SLUG_CHARS;
    if raw.len() > max {
        return Err(refused(format!("must be at most {max} characters")));
    }
    let valid_segments = raw.split('-').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    });
    if !valid_segments {
        return Err(refused(
            "must use lowercase letters, digits and single hyphens between segments".to_owned(),
        ));
    }
    Ok(raw)
}

/// Schema-only shape of a tenant creator (`userId`, `roleName`), avoiding a
/// `Summary` component name collision with `organizations::Summary` and
/// `projects::Summary` in the console `OpenAPI` document.
#[derive(schemars::JsonSchema)]
#[schemars(rename_all = "camelCase")]
#[expect(dead_code, reason = "used solely by #[schemars(with = ...)]")]
pub(super) struct Creator {
    user_id: UserId,
    role_name: String,
}

/// The user who joins a newly created tenant: the caller when it is a person.
pub(super) fn user_creator(call: &Call<'_>) -> Option<UserId> {
    match call.principal() {
        Some(Principal::User(user)) => Some(user.clone()),
        Some(Principal::Robot(_)) | None => None,
    }
}
