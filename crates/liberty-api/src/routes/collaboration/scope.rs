//! Shared request scoping, tenant isolation, and authorization for
//! collaboration endpoints (human review: auth & multi-tenant isolation).

use std::sync::Arc;

use http::HeaderMap;
use liberty_auth::{
    AccessDenied, AuthError, BuiltinRole, Identity, authorize_member, write_grants,
};
use liberty_core::{DatasetScope, OrganizationId, TransactionId};
use liberty_groq::{Caller, Constraint, parse as parse_groq};
use liberty_mutate::{COMMENT_TYPE, StoredComment};
use liberty_store::{AddonProfile, CollaborationStoreHandle, DatasetHandle, ReadAccess, ReadGrant};
use liberty_wire::collaboration::{CollaborationParams, CommentResource};

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{CheckedProject, RequestIdentity, credentials};
use crate::framework::{GrantLookup, ResolvedReadAccess, grant_error, resolve_dataset_grants};
use crate::host::HostTarget;
use crate::state::AppState;

/// Fully validated, authorized request context for one collaboration call.
pub(super) struct CollaborationContext {
    pub(super) organization_id: OrganizationId,
    pub(super) resource: CommentResource,
    pub(super) transaction_id: Option<TransactionId>,
    pub(super) identity: Identity,
    pub(super) user_id: String,
    pub(super) dataset_read_access: ReadAccess,
    pub(super) store_handle: Option<CollaborationStoreHandle>,
}

impl CollaborationContext {
    /// Resolves query params, checks host/project/org/dataset invariants,
    /// authenticates the caller for the target project, resolves dataset read
    /// access, and looks up any existing collaboration store WITHOUT writing.
    /// The caller retains the slot through any follow-up store work, then
    /// releases it before waiting for a query slot or opening a subscription.
    pub(super) async fn resolve_read(
        state: &AppState,
        budget: &RequestBudget,
        pairs: &[(String, String)],
        identity: RequestIdentity,
        target: &HostTarget,
        checked_project: Option<&CheckedProject>,
        headers: &HeaderMap,
    ) -> Result<(StoreSlot, Self, Vec<(String, String)>), ApiError> {
        let (params, remaining) = CollaborationParams::extract(pairs)
            .map_err(|err| ApiError::CollaborationBadRequest(err.to_string()))?;
        let scope = params.resource.dataset_scope().clone();
        check_host_matches_project(target, &scope)?;
        let slot = StoreSlot::take(budget).await?;
        let project_identity =
            authenticate_for_project(state, target, checked_project, headers, identity, &scope)
                .await?;
        let user_id = project_identity
            .user
            .as_ref()
            .ok_or(ApiError::from(AuthError::SessionNotFound))?
            .id()
            .to_owned();

        let project = state.store.catalog().project(&scope.project).await?;
        if project.organization != params.organization_id {
            return Err(ApiError::CollaborationForbidden(
                "Project does not belong to the requested organization".to_owned(),
            ));
        }
        let dataset = state.store.dataset(&scope).await?;
        let resolved_read = ResolvedReadAccess::resolve(
            GrantLookup::Reserved(&state.grants),
            &scope,
            &project_identity,
        )
        .await?;
        let dataset_read_access = resolved_read.for_acl(dataset.acl_mode);
        let store_handle = state
            .store
            .collaboration()
            .find(&params.organization_id)
            .await?;

        Ok((
            slot,
            Self {
                organization_id: params.organization_id,
                resource: params.resource,
                transaction_id: params.transaction_id,
                identity: project_identity,
                user_id,
                dataset_read_access,
                store_handle,
            },
            remaining,
        ))
    }

    /// Ensures the organization's collaboration store exists (only issuing
    /// `INSERT` if [`Self::resolve_read`] found none) and returns its handle.
    pub(super) async fn ensure_store(
        &mut self,
        state: &AppState,
    ) -> Result<CollaborationStoreHandle, ApiError> {
        if let Some(handle) = &self.store_handle {
            return Ok(handle.clone());
        }
        let handle = state
            .store
            .collaboration()
            .ensure(&self.organization_id)
            .await?;
        self.store_handle = Some(handle.clone());
        Ok(handle)
    }

    /// The addressed content/addon [`DatasetScope`].
    pub(super) fn scope(&self) -> &DatasetScope {
        self.resource.dataset_scope()
    }

    /// The `target.document._ref` prefix (`dataset:<project>.<dataset>:`).
    pub(super) fn resource_prefix(&self) -> String {
        self.resource.target_ref_prefix()
    }

    /// Private [`DatasetHandle`] view of `handle` for `liberty-listen`.
    pub(super) fn collaboration_dataset_handle(
        &self,
        handle: &CollaborationStoreHandle,
    ) -> DatasetHandle {
        handle.dataset_handle(self.scope())
    }

    /// Multi-tenant [`ReadAccess`] enforced on EVERY GROQ query and SSE
    /// listener against the org's collaboration store: callers can ONLY see
    /// `sanity.comment` documents targeting the authorized resource, and
    /// nothing at all if their role denies reads on the dataset.
    pub(super) fn collaboration_read_access(&self) -> Result<ReadAccess, ApiError> {
        if self.dataset_read_denied() {
            return Ok(ReadAccess::Granted(ReadGrant::deny_all()));
        }
        let prefix = self.resource_prefix();
        let filter = format!(
            r#"_type == "{COMMENT_TYPE}" && string::startsWith(target.document._ref, "{prefix}")"#
        );
        let parsed = parse_groq(&filter)
            .map_err(|err| ApiError::internal(format!("collaboration read grant: {err}")))?;
        let grant = ReadGrant::from_compiled(
            Some(Constraint::TypeIn(vec![Arc::from(COMMENT_TYPE)])),
            false,
            vec![(filter, Arc::new(parsed))],
            Caller::in_dataset(self.scope(), self.identity.user_id()),
        );
        Ok(ReadAccess::Granted(grant))
    }

    /// Verifies that the caller may create comments, react, or toggle thread
    /// status on this resource:
    /// - Project administrators are always allowed.
    /// - Any role denied reads on the dataset is refused (`403`), preventing
    ///   write-only custom roles from exfiltrating comment text or snapshots
    ///   through mutation responses.
    /// - Built-in project roles (including `viewer`, matching G1) are allowed.
    /// - Custom roles require at least one write grant (with
    ///   `AddonProfile::Comments` layered).
    pub(super) async fn require_comment_write(&self, state: &AppState) -> Result<(), ApiError> {
        if self.identity.is_administrator() {
            return Ok(());
        }
        if self.dataset_read_denied() {
            return Err(ApiError::CollaborationForbidden(
                "You do not have permission to access comments on this dataset".to_owned(),
            ));
        }
        if self
            .identity
            .role_names()
            .any(|name| BuiltinRole::named(name).is_some())
        {
            return Ok(());
        }
        let compiled = resolve_dataset_grants(
            &state.grants,
            &self.scope().project,
            &self.identity,
            Some(AddonProfile::Comments),
        )
        .await?;
        let grants = write_grants(&self.identity, self.scope(), compiled.as_ref())
            .map_err(|err| grant_error(&err))?;
        if grants.is_deny_all() {
            return Err(ApiError::CollaborationForbidden(
                "You do not have permission to write comments".to_owned(),
            ));
        }
        Ok(())
    }

    /// Verifies that the caller is either the comment's original author
    /// (`_system.createdBy`) or a project administrator.
    pub(super) fn require_author_or_admin(&self, comment: &StoredComment) -> Result<(), ApiError> {
        require_author_or_admin_for(&self.identity, &self.user_id, comment)
    }

    fn dataset_read_denied(&self) -> bool {
        match &self.dataset_read_access {
            ReadAccess::Nothing => true,
            ReadAccess::Granted(grant) => grant.is_deny_all(),
            ReadAccess::All | ReadAccess::PublicRootIds => false,
        }
    }
}

/// Standalone author-or-admin check usable inside `Send + 'static` thread
/// transaction closures.
pub(super) fn require_author_or_admin_for(
    identity: &Identity,
    user_id: &str,
    comment: &StoredComment,
) -> Result<(), ApiError> {
    if identity.is_administrator() || comment.created_by.as_deref() == Some(user_id) {
        return Ok(());
    }
    Err(ApiError::CollaborationForbidden(
        "Only the comment author or a project administrator may modify or delete this comment"
            .to_owned(),
    ))
}

/// Why the comments of a project the caller may not use are refused.
const NO_ACCESS: &str = "You do not have access to this project";

fn check_host_matches_project(target: &HostTarget, scope: &DatasetScope) -> Result<(), ApiError> {
    match target {
        HostTarget::Project(host_project) if *host_project != scope.project => {
            Err(ApiError::CollaborationBadRequest(format!(
                "resourceId project {:?} does not match host project {:?}",
                scope.project.as_str(),
                host_project.as_str()
            )))
        }
        HostTarget::Project(_) | HostTarget::Global => Ok(()),
        HostTarget::Cdn => Err(ApiError::ProjectRequired),
    }
}

/// The caller as a member of `scope`'s project. On its host, or where the
/// path named it, the central auth rules checked that already; on the
/// global host the comments may name another project, whose membership is
/// checked here by the same rule (anonymous 401, a stranger 403).
async fn authenticate_for_project(
    state: &AppState,
    target: &HostTarget,
    checked_project: Option<&CheckedProject>,
    headers: &HeaderMap,
    identity: RequestIdentity,
    scope: &DatasetScope,
) -> Result<Identity, ApiError> {
    if matches!(target, HostTarget::Project(_))
        || checked_project.is_some_and(|checked| *checked.project() == scope.project)
    {
        return Ok(identity.0);
    }
    let creds = credentials(headers)?;
    let no_access = || ApiError::CollaborationForbidden(NO_ACCESS.to_owned());
    match state.auth.authenticate(Some(&scope.project), &creds).await {
        Ok(project_identity) => match authorize_member(&project_identity, Some(&scope.project)) {
            Ok(()) => Ok(project_identity),
            Err(AccessDenied::NoRole) => Err(no_access()),
            Err(
                refused @ (AccessDenied::Anonymous
                | AccessDenied::Missing(_)
                | AccessDenied::MissingInProject(_)),
            ) => Err(refused.into()),
        },
        Err(AuthError::SessionNotFound) => Err(no_access()),
        Err(err @ (AuthError::Lookup(_) | AuthError::Clock(_) | AuthError::Busy)) => {
            Err(err.into())
        }
    }
}
