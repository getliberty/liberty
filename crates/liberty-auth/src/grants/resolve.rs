//! Combine only the document grants attached to this identity. Project
//! permissions use their own tier checks. Human review: role composition.

use liberty_core::ProjectId;
use liberty_store::{AddonProfile, DatasetHandle, Store, StoreError, StoredRole};

use super::builtin::compiled_for;
use super::{CompiledGrants, GrantCompiler, GrantError, RoleDefinition};
use crate::{BuiltinRole, Identity};

/// An identity with its live project-scoped role definitions. Keeping
/// lookup separate lets HTTP release its store slot before GROQ compilation.
pub struct LoadedRoles<'a> {
    identity: &'a Identity,
    custom: Vec<StoredRole>,
}

impl Identity {
    fn custom_role_names(&self) -> impl Iterator<Item = &str> {
        self.role_names()
            .filter(|name| BuiltinRole::named(name).is_none())
    }

    /// Whether resolving this identity needs a store slot.
    pub fn needs_role_lookup(&self) -> bool {
        self.holds_role() && self.custom_role_names().next().is_some()
    }

    /// Read the live addon profile only when it can affect a grant.
    /// Check every role, including secondary assignments on robot tokens.
    pub async fn grant_profile(
        &self,
        store: &Store,
        dataset: &DatasetHandle,
    ) -> Result<Option<AddonProfile>, StoreError> {
        if self.role_names().any(super::builtin::varies_by_profile) {
            store.catalog().addons().profile_by_id(dataset.id).await
        } else {
            Ok(None)
        }
    }

    /// Fetch custom roles in one statement. Removed roles confer no grants,
    /// and an identity holding no role (anonymous, a stranger) none at all.
    pub async fn load_roles(
        &self,
        store: &Store,
        project: &ProjectId,
    ) -> Result<LoadedRoles<'_>, StoreError> {
        let mut loaded = LoadedRoles::builtins(self);
        if !self.holds_role() {
            return Ok(loaded);
        }
        let mut names = self.custom_role_names();
        let Some(first) = names.next() else {
            return Ok(loaded);
        };
        let access = store.access();
        let roles = access.roles();
        if let Some(second) = names.next() {
            let mut keys = vec![first, second];
            keys.extend(names);
            loaded.custom = roles.find_many(project, &keys).await?;
            // SQL gives no order. Tie-break custom roles like the identity.
            loaded.custom.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        } else if let Some(row) = roles.find(project, first).await? {
            loaded.custom.push(row);
        }
        Ok(loaded)
    }

    pub(crate) fn builtin_grants(&self) -> Result<Option<CompiledGrants>, GrantError> {
        LoadedRoles::builtins(self).compile(None)
    }
}

impl<'a> LoadedRoles<'a> {
    fn builtins(identity: &'a Identity) -> Self {
        Self {
            identity,
            custom: Vec::new(),
        }
    }

    /// Preserve each predicate and its own permission set. The evaluator
    /// already takes the union separately for each operation. Built-ins
    /// reuse compiled queries, including grants specific to the addon.
    pub fn compile(
        self,
        addon: Option<AddonProfile>,
    ) -> Result<Option<CompiledGrants>, GrantError> {
        self.compile_using(addon, |_, def| CompiledGrants::compile(def))
    }

    /// The same live grants as [`Self::compile`], with request-independent
    /// filter syntax shared across calls in this reader.
    pub fn compile_cached(
        self,
        addon: Option<AddonProfile>,
        compiler: &GrantCompiler,
    ) -> Result<Option<CompiledGrants>, GrantError> {
        self.compile_using(addon, |project, def| compiler.compile(project, def))
    }

    fn compile_using(
        self,
        addon: Option<AddonProfile>,
        compile: impl Fn(&ProjectId, &RoleDefinition) -> Result<CompiledGrants, GrantError>,
    ) -> Result<Option<CompiledGrants>, GrantError> {
        if !self.identity.holds_role() {
            return Ok(None);
        }
        let builtin = self
            .identity
            .role_names()
            .filter(|name| BuiltinRole::named(name).is_some())
            .map(|name| compiled_for(name, addon));
        let custom = self.custom.iter().map(|row| {
            let mut def = RoleDefinition::from_stored(row)?;
            if let Some(profile) = addon {
                def = def.with_addon(profile);
            }
            compile(&row.project, &def)
        });
        let mut roles = builtin.chain(custom);
        let Some(mut primary) = roles.next().transpose()? else {
            return Ok(None);
        };
        if let Some(second) = roles.next().transpose()? {
            // O(total rules) once for multi-role requests. Query ASTs
            // stay shared. Single-role requests keep their original Arc.
            let mut rules = primary.grants.to_vec();
            rules.extend_from_slice(&second.grants);
            for role in roles {
                rules.extend_from_slice(&role?.grants);
            }
            primary.grants = rules.into();
        }
        Ok(Some(primary))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::UserId;

    use crate::{Identity, Role, RoleName, User};

    fn identity_with_roles(role: Role, names: &[&str]) -> Identity {
        let uid: UserId = "u-alice".parse().unwrap();
        let role_names: Vec<RoleName> = names.iter().map(|name| name.parse().unwrap()).collect();
        Identity {
            user: Some(User::session(uid, "Alice", "alice@example.test")),
            role,
            role_names: Arc::from(role_names),
        }
    }

    #[test]
    fn custom_role_names_filters_out_builtins() {
        let anonymous = Identity::anonymous();
        assert_eq!(
            anonymous.custom_role_names().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert!(!anonymous.needs_role_lookup());

        let builtin_only = identity_with_roles(Role::Viewer, &["viewer"]);
        assert_eq!(
            builtin_only.custom_role_names().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert!(!builtin_only.needs_role_lookup());

        let mixed =
            identity_with_roles(Role::Viewer, &["viewer", "custom-writer", "custom-reader"]);
        assert_eq!(
            mixed.custom_role_names().collect::<Vec<_>>(),
            vec!["custom-writer", "custom-reader"]
        );
        assert!(mixed.needs_role_lookup());
    }
}
