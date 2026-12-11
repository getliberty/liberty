//! Single source of truth for resolving an authenticated caller's compiled
//! role grants and [`ReadAccess`] in a project/dataset, including addon
//! dataset inheritance (M5 Task G2a; human review: auth).

use std::sync::Arc;

use liberty_auth::{
    CompiledGrants, GrantCompiler, GrantError, Identity, Permission, anonymous_access, read_access,
    write_grants,
};
use liberty_core::{AclMode, DatasetScope, ProjectId};
use liberty_groq::QueryCache;
use liberty_store::{AddonProfile, DatasetHandle, ReadAccess, ReadGrant, Store, WriteGrants};

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;

/// The store and its reader-local compiler travel together for HTTP and MCP.
/// Only parsed filter syntax is reusable. Authorize from live definitions.
pub(crate) struct GrantResolver {
    pub(crate) store: Store,
    /// Shared with the cache telemetry (`telemetry::NodeCaches`).
    pub(crate) compiler: Arc<GrantCompiler>,
}

impl GrantResolver {
    pub(crate) fn new(store: Store) -> Self {
        Self {
            store,
            compiler: Arc::new(GrantCompiler::default()),
        }
    }
}

impl std::fmt::Debug for GrantResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantResolver").finish_non_exhaustive()
    }
}

/// Read grants may be resolved inside an existing store reservation, or
/// before query admission. Only a custom role needs a database connection.
pub(crate) enum GrantLookup<'a> {
    Reserved(&'a GrantResolver),
    BeforeQuery(&'a GrantResolver, &'a RequestBudget),
}

/// Resolved read-access policy for one request, ready to turn the dataset's
/// snapshot [`AclMode`] into a [`ReadAccess`] without further I/O or errors.
#[derive(Debug, Clone)]
pub(crate) enum ResolvedReadAccess {
    /// Anonymous caller, or a stranger holding no role in the project:
    /// resolved from the dataset's [`AclMode`] in the read snapshot
    /// ([`anonymous_access`]).
    Anonymous,
    /// A caller holding a role: already resolved from its compiled role grants
    /// (administrator shortcut to [`ReadAccess::All`], else
    /// [`ReadAccess::Granted`]).
    Fixed(ReadAccess),
}

impl ResolvedReadAccess {
    /// Resolves the caller's read access for `scope` once before opening the
    /// store read, propagating any store or grant compilation error.
    ///
    /// Fast path (zero DB queries): anonymous callers and strangers, built-in administrators
    /// (`ReadAccess::All`), and built-in roles (cached once via
    /// [`liberty_auth::builtin_compiled`]). Custom roles read `public.roles` once and fail
    /// closed (`ReadGrant::deny_all()`) if the role row is absent.
    pub(crate) async fn resolve(
        lookup: GrantLookup<'_>,
        scope: &DatasetScope,
        identity: &Identity,
    ) -> Result<Self, ApiError> {
        if !identity.holds_role() {
            return Ok(Self::Anonymous);
        }
        if identity.is_administrator() {
            return Ok(Self::Fixed(ReadAccess::All));
        }
        let compiled = compile_grants(lookup, &scope.project, identity, None).await?;
        let access = match compiled {
            Some(ref grants) => read_access(identity, scope, AclMode::Private, Some(grants))
                .map_err(|err| grant_error(&err))?,
            None => ReadAccess::Granted(ReadGrant::deny_all()),
        };
        Ok(Self::Fixed(access))
    }

    /// Produces the [`ReadAccess`] for a dataset whose snapshot ACL mode is
    /// `acl`.
    pub(crate) fn for_acl(&self, acl: AclMode) -> ReadAccess {
        match self {
            Self::Anonymous => anonymous_access(acl),
            Self::Fixed(access) => access.clone(),
        }
    }

    /// The compiled queries this caller compiles `scope`'s query texts
    /// through ([`compiled_queries_for`]): one dataset lookup, for
    /// anonymous callers only (their access follows the dataset's ACL).
    pub(crate) async fn compiled_queries<'a>(
        &self,
        grants: &GrantResolver,
        scope: &DatasetScope,
        shared: &'a Arc<QueryCache>,
    ) -> Result<Option<&'a Arc<QueryCache>>, ApiError> {
        Ok(match self {
            Self::Anonymous => {
                let acl = grants.store.dataset(scope).await?.acl_mode;
                compiled_queries_for(&anonymous_access(acl), shared)
            }
            Self::Fixed(access) => compiled_queries_for(access, shared),
        })
    }
}

/// The compiled queries a caller with `access` compiles through: the
/// project's `shared` cache, or none when `access` reads no document, so a
/// caller who may read nothing cannot time which texts the project's
/// readers ran; its answer is the same. The one check of `/data/query`,
/// listeners and comment queries.
pub(crate) fn compiled_queries_for<'a>(
    access: &ReadAccess,
    shared: &'a Arc<QueryCache>,
) -> Option<&'a Arc<QueryCache>> {
    (!access.allows_nothing()).then_some(shared)
}

/// Resolves the caller's [`CompiledGrants`] in `project`, layering any
/// addon-dataset grants when `addon` is `Some(profile)` (e.g. `viewer` comment
/// creation/update on a [`AddonProfile::Comments`] dataset).
///
/// Returns `Ok(None)` when `identity` holds no role in the project, or
/// references a custom role row that no longer exists (fail-closed).
pub(crate) async fn resolve_dataset_grants(
    resolver: &GrantResolver,
    project: &ProjectId,
    identity: &Identity,
    addon: Option<AddonProfile>,
) -> Result<Option<CompiledGrants>, ApiError> {
    compile_grants(GrantLookup::Reserved(resolver), project, identity, addon).await
}

async fn compile_grants(
    lookup: GrantLookup<'_>,
    project: &ProjectId,
    identity: &Identity,
    addon: Option<AddonProfile>,
) -> Result<Option<CompiledGrants>, ApiError> {
    let (resolver, slot) = match lookup {
        GrantLookup::BeforeQuery(resolver, budget) if identity.needs_role_lookup() => {
            (resolver, Some(StoreSlot::take(budget).await?))
        }
        GrantLookup::Reserved(resolver) | GrantLookup::BeforeQuery(resolver, _) => (resolver, None),
    };
    let loaded = identity.load_roles(&resolver.store, project).await?;
    drop(slot);
    loaded
        .compile_cached(addon, &resolver.compiler)
        .map_err(|err| grant_error(&err))
}

pub(crate) fn grant_error(error: &GrantError) -> ApiError {
    ApiError::internal(format!("role grants: {error}"))
}

/// Resolved per-request write grants and query-selection read access for one
/// commit on a dataset (M5 Task G2b; human review: auth).
pub(crate) struct ResolvedCommitAccess {
    pub(crate) write_grants: WriteGrants,
    pub(crate) selection_access: ReadAccess,
}

impl ResolvedCommitAccess {
    /// Resolves `identity`'s write grants and selection read access for
    /// `dataset`, layering addon-dataset rules (e.g. `viewer` comment writes
    /// on `<ds>-comments`). Built-in administrators shortcut with zero extra
    /// database queries.
    pub(crate) async fn resolve(
        resolver: &GrantResolver,
        dataset: &DatasetHandle,
        identity: &Identity,
    ) -> Result<Self, ApiError> {
        if !identity.holds_role() {
            return Ok(Self {
                write_grants: WriteGrants::deny_all(),
                selection_access: ReadAccess::Nothing,
            });
        }
        if identity.is_administrator() {
            return Ok(Self {
                write_grants: WriteGrants::allow_all(),
                selection_access: ReadAccess::All,
            });
        }
        let addon = identity.grant_profile(&resolver.store, dataset).await?;
        let compiled =
            resolve_dataset_grants(resolver, &dataset.scope.project, identity, addon).await?;
        let grants = write_grants(identity, &dataset.scope, compiled.as_ref())
            .map_err(|err| grant_error(&err))?;
        let selection_access = match compiled {
            Some(ref compiled) => {
                read_access(identity, &dataset.scope, dataset.acl_mode, Some(compiled))
                    .map_err(|err| grant_error(&err))?
            }
            None => ReadAccess::Granted(ReadGrant::deny_all()),
        };
        Ok(Self {
            write_grants: grants,
            selection_access,
        })
    }
}

/// Verifies that `identity` holds at least one write permission (`create` or
/// `update`) on parent datasets of `project`, failing closed with 403
/// `insufficientPermissionsError` for read-only roles (such as `viewer` or
/// custom read-only roles). Runs before dataset lookup so read-only callers
/// cannot probe parent dataset existence (M5 Review Focus #5).
pub(crate) async fn require_parent_write_access(
    resolver: &GrantResolver,
    project: &ProjectId,
    scope: Option<&DatasetScope>,
    identity: &Identity,
) -> Result<(), ApiError> {
    if identity.is_administrator() {
        return Ok(());
    }
    let compiled = resolve_dataset_grants(resolver, project, identity, None).await?;
    let denied = match scope {
        Some(scope) => write_grants(identity, scope, compiled.as_ref())
            .map_err(|err| grant_error(&err))?
            .is_deny_all(),
        None => {
            !identity.holds_role()
                || !compiled.as_ref().is_some_and(|grants| {
                    grants.has_permission(Permission::Create)
                        || grants.has_permission(Permission::Update)
                        || grants.has_permission(Permission::EditHistory)
                })
        }
    };
    if denied {
        return Err(ApiError::PermissionDenied(
            "You do not have permission to write to this dataset".to_owned(),
        ));
    }
    Ok(())
}
