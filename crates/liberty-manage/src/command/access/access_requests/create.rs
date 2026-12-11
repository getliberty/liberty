//! The requester's commands: `access_request.create`, `.mine` and
//! `.state`. The signed-in user is the authority (the row's requirement is
//! `Holder`, at the instance): a requester is outside the project, so no
//! tenant scope could admit it. Every statement names the caller's own user
//! id, and a robot or the local operator is refused. The user's row is
//! locked before its requests are counted, so two concurrent requests cannot
//! both pass the per-user limit.
//! Human review: auth (requester authority), tenancy (what `state` reveals).

use futures_util::future::BoxFuture;
use liberty_auth::RoleName;
use liberty_core::{ManagementLimits, UserId};
use liberty_store::{AccessRequestCreation, AccessRequestDraft, AccessRequestKind, ManageCatalog};

use super::{
    AccessRequest, Create, Eligibility, Mine, POLICY, RequestKind, RequestStatus, State, standing,
};
use crate::audit::{Change, Subject};
use crate::catalog::{Requirement, TargetLevel};
use crate::command::invites::role_refusal;
use crate::error::{Conflict, Error, Missing, Result, ValidationError};
use crate::policy::AccessRequestPolicy;
use crate::principal::Principal;
use crate::service::{Applied, Call, Handler, LARGEST_PAGE, ManageTx, ReadCommand};

/// The signed-in user calling; a robot or the local operator asks for no
/// access.
fn requester<'a>(call: &Call<'a>) -> Result<&'a UserId> {
    match call.principal() {
        Some(Principal::User(user)) => Ok(user),
        _ => Err(Error::Forbidden {
            missing: Requirement::Holder,
        }),
    }
}

const NO_PROJECT: Error = Error::NotFound(Missing::Target(TargetLevel::Project));

/// Refuses requester text the store could not hold: too long, or with a
/// NUL (no Postgres text holds one) or, in a URL, any control character.
fn check_text(
    field: &'static str,
    text: Option<&str>,
    fits: impl Fn(&str) -> bool,
) -> std::result::Result<(), ValidationError> {
    match text {
        Some(text) if !fits(text) => Err(ValidationError::Field {
            field,
            reason: "is too long or holds a control character".to_owned(),
        }),
        _ => Ok(()),
    }
}

impl crate::service::Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        check_text("note", self.note.as_deref(), |note| {
            note.chars().count() <= ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS
                && !note.contains('\0')
        })?;
        check_text("request_url", self.request_url.as_deref(), |url| {
            url.len() <= ManagementLimits::MAX_ACCESS_REQUEST_URL_BYTES
                && !url.chars().any(char::is_control)
        })?;
        let field = |reason| ValidationError::Field {
            field: "requested_role",
            reason,
        };
        match (&self.requested_role, self.kind) {
            (Some(role), _) => RoleName::new(role.as_str())
                .map(drop)
                .map_err(|error| field(role_refusal(&error))),
            (None, RequestKind::Role) => Err(field("is required for a role request".to_owned())),
            (None, RequestKind::Access) => Ok(()),
        }
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        Subject::AccessRequest(self.id.clone())
    }

    fn plan(&self) -> Result<Change> {
        let fields = standing(&self.id, &self.project, RequestStatus::Pending);
        Ok(Change::created(fields.with("type", &self.kind)))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<AccessRequest>>> {
        Box::pin(async move {
            let user = requester(call)?;
            if !ManageCatalog::lock_requester(tx.conn(), user).await? {
                return Err(Error::Forbidden {
                    missing: Requirement::Holder,
                });
            }
            let kind = AccessRequestKind::from(self.kind);
            let standing = ManageCatalog::access_request_standing(
                tx.conn(),
                user,
                &self.project,
                kind,
                POLICY.lifetime,
            )
            .await?
            .ok_or(NO_PROJECT)?;
            POLICY.admits(kind, standing)?;
            let draft = AccessRequestDraft {
                id: &self.id,
                project: &self.project,
                user,
                kind,
                requested_role: self.requested_role.as_deref(),
                note: self.note.as_deref(),
                request_url: self.request_url.as_deref(),
                lifetime: POLICY.lifetime,
            };
            let stored = match ManageCatalog::create_access_request(tx.conn(), draft).await? {
                AccessRequestCreation::Created(stored) => *stored,
                AccessRequestCreation::PendingExists => {
                    return Err(Error::Conflict(Conflict::RequestPending));
                }
                AccessRequestCreation::RoleOrProjectGone if self.requested_role.is_some() => {
                    return Err(Error::NotFound(Missing::Role));
                }
                AccessRequestCreation::RoleOrProjectGone => return Err(NO_PROJECT),
            };
            Ok(Applied {
                output: stored.into(),
                change: self.plan()?,
            })
        })
    }
}

/// The caller's own requests: the instance's audit target, as every
/// holder read.
impl ReadCommand for Mine {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Vec<AccessRequest>> {
        let user = requester(call)?;
        let rows = ManageCatalog::own_access_requests(tx.conn(), user, LARGEST_PAGE).await?;
        Ok(rows.into_iter().map(AccessRequest::from).collect())
    }
}

impl ReadCommand for State {
    fn reads(&self) -> Subject {
        Subject::Project(self.project.clone())
    }

    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Eligibility> {
        let user = requester(call)?;
        let standing = ManageCatalog::access_request_standing(
            tx.conn(),
            user,
            &self.project,
            AccessRequestKind::Access,
            POLICY.lifetime,
        )
        .await?;
        Ok(AccessRequestPolicy::eligibility(standing))
    }
}
