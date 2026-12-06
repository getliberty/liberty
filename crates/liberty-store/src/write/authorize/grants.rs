//! [`WriteGrants`], [`WriteAuthorizer`], and per-document transition checks
//! (M5 Task G2b; human review: auth).
//!
//! Enforces:
//! 1. `_.groups.*` documents are read-only projections (refused even for admins).
//! 2. `None -> Some(after)` requires `create` on `after`;
//!    `Some(before) -> Some(after)` requires `update` on both `before` and `after`;
//!    `Some(before) -> None` requires `update` on `before`.
//! 3. Deletes/discards with `purge: true` additionally require `editHistory`.

use std::collections::HashSet;
use std::fmt;

use liberty_core::DocumentId;
use liberty_core::Permission::{self, Create, EditHistory, Update};
use liberty_mutate::{Operation, TxnPlan};
use liberty_value::Value as DocValue;

use super::purge::PurgeScope;
use crate::access::reject_system_group_write;
use crate::documents::ReadGrant;
use crate::error::StoreError;
use crate::write::CommitError;

/// Compiled per-document write grants enforced on every planned document write
/// before `commit_txn` (M5 Task G2b; human review: auth).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrants {
    create: ReadGrant,
    update: ReadGrant,
    edit_history: ReadGrant,
}

impl WriteGrants {
    /// Permits every document write (administrators and internal commits).
    /// `_.groups.*` writes are still refused by [`check`].
    pub fn allow_all() -> Self {
        Self::new(
            ReadGrant::allow_all(),
            ReadGrant::allow_all(),
            ReadGrant::allow_all(),
        )
    }

    /// Refuses every document write (fail-closed default for read-only roles).
    pub fn deny_all() -> Self {
        Self::new(
            ReadGrant::deny_all(),
            ReadGrant::deny_all(),
            ReadGrant::deny_all(),
        )
    }

    /// Builds write grants from compiled `create`, `update`, and `editHistory`
    /// predicates.
    pub fn new(create: ReadGrant, update: ReadGrant, edit_history: ReadGrant) -> Self {
        Self {
            create,
            update,
            edit_history,
        }
    }

    /// Whether every write permission is unconditionally allowed.
    pub fn is_allow_all(&self) -> bool {
        self.create.is_allow_all() && self.update.is_allow_all() && self.edit_history.is_allow_all()
    }

    /// Whether neither `create` nor `update` can allow any document.
    pub fn is_deny_all(&self) -> bool {
        self.create.is_deny_all() && self.update.is_deny_all()
    }

    /// The compiled `create` predicate.
    pub fn create_grant(&self) -> &ReadGrant {
        &self.create
    }

    /// The compiled `update` predicate.
    pub fn update_grant(&self) -> &ReadGrant {
        &self.update
    }

    /// The compiled `editHistory` predicate.
    pub fn edit_history_grant(&self) -> &ReadGrant {
        &self.edit_history
    }

    /// Fast-path gate for per-document write checks: returns `Ok(false)` when
    /// every write is unconditionally allowed, `Err(deny_dataset_write())`
    /// when neither `create` nor `update` can allow any document, and
    /// `Ok(true)` when per-document grant evaluation is required.
    pub(super) fn requires_document_checks(&self) -> Result<bool, CommitError> {
        if self.is_allow_all() {
            Ok(false)
        } else if self.is_deny_all() {
            Err(deny_dataset_write())
        } else {
            Ok(true)
        }
    }
}

/// Port invoked once per planned commit before `commit_txn` to enforce write
/// grants on every document in the plan (M5-F1 seam; M5-G2b implementation).
pub(crate) trait WriteAuthorizer: fmt::Debug + Send + Sync {
    /// Verifies that every write in `plan` is permitted by `grants`.
    fn check(
        &self,
        plan: &TxnPlan<'_>,
        purge: &PurgeScope,
        grants: &WriteGrants,
    ) -> Result<(), CommitError>;
}

/// Production write-grant authorizer enforcing `system.group` read-only
/// protection and per-document `create`, `update`, and `editHistory` grants.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GrantAuthorizer;

impl WriteAuthorizer for GrantAuthorizer {
    fn check(
        &self,
        plan: &TxnPlan<'_>,
        purge: &PurgeScope,
        grants: &WriteGrants,
    ) -> Result<(), CommitError> {
        check(plan, purge, grants)
    }
}

/// Dataset-level write denial when a caller holds neither `create` nor `update`.
pub(crate) fn deny_dataset_write() -> CommitError {
    CommitError::PermissionDenied {
        id: None,
        permission: None,
        index: None,
        reason: "You do not have permission to write to this dataset".to_owned(),
    }
}

/// Checks `system.group` write refusal and per-document write grants against
/// every planned write and no-op `createIfNotExists` result in `plan`.
pub(crate) fn check(
    plan: &TxnPlan<'_>,
    purge: &PurgeScope,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    for write in plan.writes() {
        reject_system_group_id(write.id)?;
    }
    for result in plan.results() {
        reject_system_group_id(result.id)?;
    }
    if !grants.requires_document_checks()? {
        return Ok(());
    }
    let mut purged_checked = HashSet::new();
    for write in plan.writes() {
        match (write.before, write.after) {
            (None, Some(after)) => require_doc(&grants.create, write.id, after, Create)?,
            (Some(before), after) => {
                require_doc(&grants.update, write.id, &before.body, Update)?;
                if let Some(after) = after {
                    require_doc(&grants.update, write.id, after, Update)?;
                }
                if purge.covers(write.id) {
                    require_doc(&grants.edit_history, write.id, &before.body, EditHistory)?;
                    purged_checked.insert(write.id.clone());
                }
            }
            (None, None) => {}
        }
    }
    for result in plan.results() {
        if result.operation == Operation::None
            && let Some(existing) = result.document
        {
            require_doc(&grants.create, result.id, existing, Create)?;
        }
    }
    if purge.has_unchecked(&purged_checked) && !grants.edit_history.is_allow_all() {
        return Err(deny_edit_history());
    }
    Ok(())
}

/// Refuses client writes targeting `_.groups.*` across every document variant
/// (`_.groups.*`, `drafts._.groups.*`, `versions.<r>._.groups.*`).
pub(super) fn reject_system_group_id(id: &DocumentId) -> Result<(), CommitError> {
    reject_system_group_write(id.base())?;
    Ok(())
}

/// Refuses `create` with a generated-id prefix targeting `_.groups.*` in any
/// variant (`_.groups.`, `drafts._.groups.`, `versions.<r>._.groups.`).
pub(super) fn reject_system_group_prefix(prefix: &str) -> Result<(), CommitError> {
    let probe = format!("{prefix}x");
    if let Ok(id) = probe.parse::<DocumentId>() {
        reject_system_group_id(&id)?;
    }
    Ok(())
}

pub(super) fn deny_edit_history() -> CommitError {
    CommitError::PermissionDenied {
        id: None,
        permission: Some(EditHistory),
        index: None,
        reason: EditHistory.insufficient(None),
    }
}

pub(super) fn deny_permission(id: &DocumentId, permission: Permission) -> CommitError {
    CommitError::PermissionDenied {
        id: Some(id.clone()),
        permission: Some(permission),
        index: None,
        reason: permission.insufficient(Some(id)),
    }
}

pub(super) fn require_id_possible(
    grant: &ReadGrant,
    id: &DocumentId,
    permission: Permission,
) -> Result<(), CommitError> {
    if grant.is_allow_all() || (!grant.is_deny_all() && grant.may_allow_id(&id.to_string())) {
        Ok(())
    } else {
        Err(deny_permission(id, permission))
    }
}

pub(super) fn require_doc(
    grant: &ReadGrant,
    id: &DocumentId,
    doc: &DocValue,
    permission: Permission,
) -> Result<(), CommitError> {
    if allows_doc(grant, id, doc)? {
        Ok(())
    } else {
        Err(deny_permission(id, permission))
    }
}

fn allows_doc(grant: &ReadGrant, id: &DocumentId, doc: &DocValue) -> Result<bool, CommitError> {
    if grant.is_allow_all() {
        return Ok(true);
    }
    if grant.is_deny_all() {
        return Ok(false);
    }
    let id_text = id.to_string();
    if !grant.may_allow_id(&id_text) {
        return Ok(false);
    }
    let groq_doc = liberty_groq::Value::from(doc);
    grant.allows_doc(&groq_doc).map_err(|error| {
        StoreError::InvalidDocument {
            id: id_text,
            reason: format!("write grant evaluation failed: {error}"),
        }
        .into()
    })
}
