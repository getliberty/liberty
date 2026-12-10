//! The tenancy stage of the pipeline: a command's [`Target`] against the
//! caller's [`TenantScope`] (resolved once per call by the store,
//! `ManageCatalog::resolve_scope`, which also applies the visibility
//! rules). A target outside the scope is [`TargetNotFound`], the answer a
//! missing target gets, so no caller learns that another tenant's id
//! exists. An admitted target comes back as [`Admitted`]: where it sits in
//! the scope; authorization attaches what the caller holds there by id.
//! The store's statements filter on the same scope, so a command that names
//! a foreign id inside its own project (a CORS origin id) is `NotFound`
//! there too.

use liberty_store::{ScopedOrganization, ScopedProject, TenantScope};

use crate::catalog::TargetLevel;
use crate::tenancy::Target;

/// A target the caller's scope does not hold; answered as `NotFound`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{} not found", noun(*.level))]
pub struct TargetNotFound {
    /// The level of the target that was not found.
    pub level: TargetLevel,
}

/// What a target of `level` is called in an answer: the one home of these
/// nouns.
pub(crate) const fn noun(level: TargetLevel) -> &'static str {
    match level {
        TargetLevel::Instance => "instance",
        TargetLevel::Organization => "organization",
        TargetLevel::Project => "project",
        TargetLevel::Dataset => "dataset",
    }
}

/// An admitted target's place in the scope: its organization and project
/// as the scope holds them (none for the instance; no project for an
/// organization). Authorization looks up what the caller holds at these
/// ids in its own grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admitted<'s> {
    /// Whether the caller sees everything (authorization reads it for
    /// instance-level commands).
    pub instance: bool,
    /// The organization the target sits in.
    pub organization: Option<&'s ScopedOrganization>,
    /// The project the target sits in.
    pub project: Option<&'s ScopedProject>,
}

impl Target {
    /// Admits the target when `scope` holds its tenant: the instance always
    /// (authorization decides), an organization when the scope holds it as
    /// a member or more (one seen only through a project is not a target),
    /// a project when the scope holds it, a dataset when it holds the
    /// dataset's project (the store answers a missing dataset). A project
    /// the scope holds always has its organization in the scope too.
    pub fn resolve_in<'s>(&self, scope: &'s TenantScope) -> Result<Admitted<'s>, TargetNotFound> {
        let (level, place) = self.admission(scope);
        place.ok_or(TargetNotFound { level })
    }

    /// The same visibility decision for a filtered read. Invisible and
    /// absent resources contribute nothing to the caller's own grants.
    pub(crate) fn admission<'s>(
        &self,
        scope: &'s TenantScope,
    ) -> (TargetLevel, Option<Admitted<'s>>) {
        let in_project = |project| {
            let project = scope.project(project)?;
            Some((scope.organization(&project.organization), Some(project)))
        };
        let (level, place) = match self {
            Self::Instance => (TargetLevel::Instance, Some((None, None))),
            Self::Organization(id) => (
                TargetLevel::Organization,
                scope
                    .organization(id)
                    .filter(|o| o.is_target())
                    .map(|o| (Some(o), None)),
            ),
            Self::Project(id) => (TargetLevel::Project, in_project(id)),
            Self::Dataset(dataset) => (TargetLevel::Dataset, in_project(&dataset.project)),
        };
        (
            level,
            place.map(|(organization, project)| Admitted {
                instance: scope.is_instance(),
                organization,
                project,
            }),
        )
    }
}
