//! The approver's commands, scoped to a project of the caller's tenancy:
//! `access_request.list`, `.approve` and `.decline`. Approving locks the
//! request, checks it is pending and live (and, for a role change, the
//! members `update` grant), then admits the requester through the member
//! commands' one change step (`roster::RoleChange`, after locking the
//! member on the project's roster): the role and, for a member, its current role within
//! the approver's [`RoleCeiling`](crate::policy::RoleCeiling), and the
//! project keeps a direct administrator. Then it closes the request, all
//! in the call's one transaction: a refusal at any step changes nothing.
//! A dry run runs every check. Lock order: the project (the pipeline's
//! tenant lock), the request, then the member's (membership,
//! administrators); no other path locks a request after a membership.
//! Human review: auth (privilege escalation through approval), tenancy,
//! transactions.

use std::future::{Future, ready};

use liberty_auth::RoleName;
use liberty_core::{AccessRequestId, ProjectId};
use liberty_store::{
    AccessRequestKind, AccessRequestLock, AccessRequestStatus, LockedMember, ManageCatalog,
    StoredAccessRequest,
};

use super::{AccessRequest, Approve, Decline, List, POLICY, RequestKind, RequestStatus, standing};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::{Command, Requirement};
use crate::command::access::roster::{RoleChange, Roster, TenantRole};
use crate::command::members::ProjectRoster;
use crate::error::{Conflict, Error, Missing, Result, ValidationError};
use crate::policy::{Action, Resource, ResourcePermission};
use crate::service::{
    Applied, Call, ManageTx, ReadCommand, Shape, Shaped, Validate, page_limit, target_gone,
};

const NO_REQUEST: Error = Error::NotFound(Missing::AccessRequest);

/// The grant a role change needs on top of the row's `invite`.
const MEMBERS_UPDATE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectMembers,
    action: Action::Update,
};

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::access_request_page(
            tx.conn(),
            call.scope(),
            &self.project,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(rows.into_iter().map(AccessRequest::from).collect())
    }
}

/// The pending request `place` names, locked until the call ends.
async fn pending(
    call: &Call<'_>,
    tx: &mut ManageTx,
    place: (&ProjectId, &AccessRequestId),
) -> Result<AccessRequestLock> {
    let locked =
        ManageCatalog::lock_access_request(tx.conn(), call.scope(), place, POLICY.lifetime)
            .await
            .map_err(target_gone)?
            .ok_or(NO_REQUEST)?;
    if locked.request.status != AccessRequestStatus::Pending {
        return Err(Error::Conflict(Conflict::RequestAnswered));
    }
    Ok(locked)
}

/// The approval of a request, before its change: the request pending and
/// live (locked), the grant a role change needs, the role, and the
/// requester's membership, locked (`None`: it joins). A requester whose
/// standing no longer fits the request's kind is refused.
struct Approval {
    request: StoredAccessRequest,
    role: String,
    held: Option<LockedMember>,
}

impl Approval {
    /// The requester's change to the approved role: through the member
    /// commands' guard (ceiling, last administrator).
    fn change(&self) -> Result<RoleChange<'_, ProjectRoster<'_>>> {
        let roster = ProjectRoster(&self.request.project);
        RoleChange::new(roster, &self.request.requested_by, &self.role)
    }
}

impl Approve {
    async fn approval(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Approval> {
        let place = (&self.project, &self.request);
        let AccessRequestLock { request, live } = pending(call, tx, place).await?;
        if !live {
            return Err(Error::Conflict(Conflict::RequestExpired));
        }
        if request.kind == AccessRequestKind::Role && !call.held().contains(MEMBERS_UPDATE) {
            return Err(Error::Forbidden {
                missing: Requirement::Grant(MEMBERS_UPDATE),
            });
        }
        let role = self
            .role
            .clone()
            .or_else(|| request.requested_role.clone())
            .ok_or_else(|| ValidationError::Field {
                field: "role",
                reason: "is required: the request names no role".to_owned(),
            })?;
        let held = ProjectRoster(&request.project)
            .lock_member(call, tx, &request.requested_by)
            .await?;
        match (&held, request.kind) {
            (Some(_), AccessRequestKind::Access) => {
                Err(Error::Conflict(Conflict::RequesterIsMember))
            }
            (None, AccessRequestKind::Role) => Err(Error::Conflict(Conflict::RequesterNotMember)),
            _ => Ok(Approval {
                request,
                role,
                held,
            }),
        }
    }
}

/// The change a dry run plans for answering the request at `place` as
/// `status`; the applied one ([`answered`]) adds the request's kind.
fn answering((project, request): (&ProjectId, &AccessRequestId), status: RequestStatus) -> Change {
    Change::updated(
        standing(request, project, RequestStatus::Pending),
        standing(request, project, status),
    )
}

/// Closes the request at `place` as `status`, answered by the caller; the
/// request as closed. Runs after [`pending`] locked it.
async fn close(
    call: &Call<'_>,
    tx: &mut ManageTx,
    place: (&ProjectId, &AccessRequestId),
    status: AccessRequestStatus,
) -> Result<StoredAccessRequest> {
    ManageCatalog::close_access_request(tx.conn(), call.scope(), place, status, call.actor_id)
        .await
        .map_err(target_gone)?
        .ok_or(NO_REQUEST)
}

/// The audit change of answering a request of `kind` as `status`.
fn answered(
    fields: impl Fn(RequestStatus) -> Fields,
    kind: RequestKind,
    status: RequestStatus,
) -> Change {
    Change::updated(
        fields(RequestStatus::Pending).with("type", &kind),
        fields(status).with("type", &kind),
    )
}

impl crate::service::Validate for Approve {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        match &self.role {
            Some(role) => RoleName::requested(role).map(drop),
            None => Ok(()),
        }
    }
}

/// Shared shape for reviewing an access request (`access_request.approve`,
/// `access_request.decline`): one subject and plan implementation.
trait ReviewCommand: Command<Output = AccessRequest> + Validate {
    const OUTCOME: RequestStatus;

    fn place(&self) -> (&ProjectId, &AccessRequestId);

    fn preview_review(
        &self,
        _call: &Call<'_>,
        _tx: &mut ManageTx,
    ) -> impl Future<Output = Result<()>> + Send {
        ready(Ok(()))
    }

    fn apply_review(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Applied<AccessRequest>>> + Send;
}

pub(crate) struct Reviewing;

impl<C: ReviewCommand> Shape<C> for Reviewing {
    fn subject(command: &C) -> Subject {
        Subject::AccessRequest(command.place().1.clone())
    }

    fn plan(command: &C) -> Result<Change> {
        Ok(answering(command.place(), C::OUTCOME))
    }

    async fn preview(command: &C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Change> {
        command.preview_review(call, tx).await?;
        Self::plan(command)
    }

    async fn apply(
        command: C,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> Result<Applied<AccessRequest>> {
        command.apply_review(call, tx).await
    }
}

impl ReviewCommand for Approve {
    const OUTCOME: RequestStatus = RequestStatus::Accepted;

    fn place(&self) -> (&ProjectId, &AccessRequestId) {
        (&self.project, &self.request)
    }

    async fn preview_review(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<()> {
        let approval = self.approval(call, tx).await?;
        approval
            .change()?
            .check(call, tx, approval.held.as_ref())
            .await?;
        Ok(())
    }

    async fn apply_review(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> Result<Applied<AccessRequest>> {
        let place = (&self.project, &self.request);
        let approval = self.approval(call, tx).await?;
        approval
            .change()?
            .run(call, tx, approval.held.as_ref())
            .await?;
        let closed = close(call, tx, place, AccessRequestStatus::Accepted).await?;
        let requester = closed.requested_by.clone();
        let fields =
            |status| standing(&self.request, &self.project, status).with("user", &requester);
        let change = answered(fields, closed.kind.into(), RequestStatus::Accepted);
        Ok(Applied {
            output: closed.into(),
            change,
        })
    }
}

impl Shaped for Approve {
    type Shape = Reviewing;
}

impl ReviewCommand for Decline {
    const OUTCOME: RequestStatus = RequestStatus::Declined;

    fn place(&self) -> (&ProjectId, &AccessRequestId) {
        (&self.project, &self.request)
    }

    async fn apply_review(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> Result<Applied<AccessRequest>> {
        let place = (&self.project, &self.request);
        pending(call, tx, place).await?;
        let closed = close(call, tx, place, AccessRequestStatus::Declined).await?;
        let fields = |status| standing(&self.request, &self.project, status);
        let change = answered(fields, closed.kind.into(), RequestStatus::Declined);
        Ok(Applied {
            output: closed.into(),
            change,
        })
    }
}

impl Shaped for Decline {
    type Shape = Reviewing;
}
