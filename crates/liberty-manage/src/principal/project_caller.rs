//! A Sanity data-plane identity as a management caller: the HTTP adapter
//! that runs Sanity's own management routes (`PUT /datasets/<name>`) through
//! the pipeline. The data-plane authenticator has already checked the
//! credential (a session, a project robot or the dev token) for one project,
//! and the route has already required the identity's project permission.
//! The caller is a member of that one project only, with the built-in roles
//! the identity holds there (a robot's capped by the robot ceiling): no
//! organization role, no instance standing, no other project. Human review:
//! auth, tenancy.

use liberty_auth::{AuthPrincipal, Identity};
use liberty_core::{ProjectId, SegmentIdError};

use crate::error::Error;
use crate::policy::{Memberships, ProjectMembership};
use crate::principal::credential::Authenticated;
use crate::principal::identity::Principal;
use crate::principal::resolve::ResolvedCaller;
use crate::principal::store_adapter::parse_builtin_project_role;

/// Why a data-plane identity cannot act as a management caller.
#[derive(Debug, thiserror::Error)]
pub enum ProjectCallerError {
    /// An anonymous identity holds no management grant: sign in first.
    #[error("anonymous callers cannot run management commands")]
    Anonymous,
    /// The identity's dev user id is not a valid id (a dev user id
    /// outside `[A-Za-z0-9_-]`): set `LIBERTY_DEV_USER_ID` to a valid id.
    #[error("the authenticated identity names no valid principal: {0}")]
    Principal(#[from] SegmentIdError),
    /// The robot ceiling could not be applied.
    #[error(transparent)]
    Memberships(#[from] Error),
}

impl ResolvedCaller {
    /// The management caller behind `identity` in `project`.
    ///
    /// This maps, it does not authenticate (as
    /// `liberty_auth::Identity::from_direct_member`): the transport must
    /// have authenticated `identity` for `project` with its data-plane
    /// authenticator, and refused it unless it holds the route's project
    /// permission there. Custom roles carry no built-in management grant
    /// (as in the store's membership reader).
    ///
    /// # Errors
    /// [`ProjectCallerError::Anonymous`] without a user;
    /// [`ProjectCallerError::Principal`] for a dev user id no principal can
    /// have.
    pub fn for_project(
        identity: &Identity,
        project: &ProjectId,
    ) -> Result<Self, ProjectCallerError> {
        let user = identity
            .user
            .as_ref()
            .ok_or(ProjectCallerError::Anonymous)?;
        let (principal, is_dev) = match user.principal() {
            AuthPrincipal::Stored(principal) => (principal.clone(), false),
            AuthPrincipal::Dev(id) => (Principal::User(id.parse()?), true),
        };
        let roles = identity
            .project_role_names()
            .filter_map(parse_builtin_project_role)
            .collect();
        let memberships = Memberships {
            instance_admin: false,
            organizations: Vec::new(),
            projects: vec![ProjectMembership {
                project: project.clone(),
                roles,
            }],
        }
        .effective_for(&principal)?;
        let authenticated = Authenticated::resolved(principal);
        Ok(if is_dev {
            Self::new_dev(authenticated, memberships)
        } else {
            Self::new(authenticated, memberships)
        })
    }
}
