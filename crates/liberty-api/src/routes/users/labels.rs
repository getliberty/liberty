//! Studio displays roles by their stored name and title. Memberships in
//! different projects can give the same identifier different titles.

use std::borrow::Cow;
use std::collections::HashSet;

use liberty_auth::{BuiltinRole, Identity, Role};
use liberty_core::ProjectId;
use liberty_store::{RoleTitleBytes, RoleTitles, Store, StoredMembership};
use liberty_wire::control::user::RoleRef;

use crate::error::ApiError;

/// One batch and its copy budget. A label cannot reach the wire without
/// first accounting for that occurrence in this response.
pub(crate) struct RoleLabels {
    titles: RoleTitles,
    budget: TitleBudget,
}

impl RoleLabels {
    pub(super) fn needs_title(name: &str) -> bool {
        BuiltinRole::named(name).is_none()
    }

    /// Include non-member callers (e.g. robot tokens) only in projects in
    /// which the credential was resolved. Never query grants for display.
    pub(crate) async fn load<'a>(
        store: &Store,
        budget: TitleBudget,
        members: impl IntoIterator<Item = &'a StoredMembership>,
        caller: Option<(&'a Identity, &'a [ProjectId])>,
    ) -> Result<Self, ApiError> {
        let mut custom = HashSet::new();
        let mut include = |project, name| {
            if Self::needs_title(name) {
                custom.insert((project, name));
            }
        };
        // An existing member overrides the token's labels in that project.
        // Do not charge a stale, unreturned title against the response.
        let caller = caller.filter(|(identity, _)| identity.needs_role_lookup());
        let user = caller.and_then(|(identity, _)| identity.user_id());
        let mut listed = HashSet::new();
        for member in members {
            include(&member.project, member.role_name.as_str());
            if Some(member.user.as_str()) == user {
                listed.insert(&member.project);
            }
        }
        if let Some((identity, projects)) = caller {
            for project in projects.iter().filter(|id| !listed.contains(id)) {
                for name in identity.role_names() {
                    include(project, name);
                }
            }
        }
        Self::fetch(store, budget, custom).await
    }

    /// Labels for roles named outside a membership (an invitation's).
    pub(crate) async fn for_roles<'a>(
        store: &Store,
        budget: TitleBudget,
        roles: impl IntoIterator<Item = (&'a ProjectId, &'a str)>,
    ) -> Result<Self, ApiError> {
        let custom = roles
            .into_iter()
            .filter(|(_, name)| Self::needs_title(name))
            .collect();
        Self::fetch(store, budget, custom).await
    }

    async fn fetch(
        store: &Store,
        budget: TitleBudget,
        custom: HashSet<(&ProjectId, &str)>,
    ) -> Result<Self, ApiError> {
        let titles = store
            .access()
            .roles()
            .titles(custom, RoleTitleBytes(budget.remaining))
            .await?
            .ok_or_else(budget.too_large)?;
        Ok(Self { titles, budget })
    }

    pub(crate) fn member(&mut self, membership: &StoredMembership) -> Result<RoleRef, ApiError> {
        self.label(&membership.role_name, Some(&membership.project))
    }

    /// The label of `project`'s role `name`.
    pub(crate) fn role(&mut self, project: &ProjectId, name: &str) -> Result<RoleRef, ApiError> {
        self.label(name, Some(project))
    }

    pub(crate) fn identity(
        &mut self,
        identity: &Identity,
        project: Option<&ProjectId>,
    ) -> Result<(String, Vec<RoleRef>), ApiError> {
        let roles = identity
            .role_names()
            .map(|name| self.label(name, project))
            .collect::<Result<_, _>>()?;
        Ok(role_labels(roles))
    }

    fn label(&mut self, name: &str, project: Option<&ProjectId>) -> Result<RoleRef, ApiError> {
        let stored = project.and_then(|id| self.titles.get(id, name));
        self.budget.copy(role_ref_for_name(name, stored))
    }
}

/// A project can list the same role for every member. Keep its title borrowed
/// until the caller has accounted for that copy in the response budget.
struct RoleLabel<'a> {
    name: &'a str,
    title: Cow<'a, str>,
}

impl RoleLabel<'_> {
    fn into_wire(self) -> RoleRef {
        RoleRef {
            name: self.name.to_owned(),
            title: self.title.into_owned(),
        }
    }
}

/// A single lower bound across every member of every returned project.
/// Serialized JSON can be larger due to escaping and other fields.
pub(crate) struct TitleBudget {
    remaining: u32,
    too_large: fn() -> ApiError,
}

impl TitleBudget {
    pub(crate) fn new(response_bytes: u32, too_large: fn() -> ApiError) -> Self {
        Self {
            remaining: response_bytes,
            too_large,
        }
    }

    fn copy(&mut self, label: RoleLabel<'_>) -> Result<RoleRef, ApiError> {
        self.remaining = u32::try_from(label.title.len())
            .ok()
            .and_then(|bytes| self.remaining.checked_sub(bytes))
            .ok_or_else(self.too_large)?;
        Ok(label.into_wire())
    }
}

pub(super) fn role_labels(roles: Vec<RoleRef>) -> (String, Vec<RoleRef>) {
    let primary = roles
        .first()
        .map_or_else(String::new, |role| role.name.clone());
    (primary, roles)
}

/// A deleted role can still be named by a cached token. Preserve its label
/// fallback here. Only the live grants resolver decides access.
fn role_ref_for_name<'a>(name: &'a str, stored: Option<&'a str>) -> RoleLabel<'a> {
    let title = stored
        .or_else(|| BuiltinRole::named(name).map(BuiltinRole::title))
        .or_else(|| (name == Role::Anonymous.name()).then_some(Role::Anonymous.title()))
        .map_or_else(|| Cow::Owned(title_case(name)), Cow::Borrowed);
    RoleLabel { name, title }
}

fn title_case(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => {
            let mut titled = first.to_uppercase().to_string();
            titled.push_str(chars.as_str());
            titled
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Role, TitleBudget, role_ref_for_name};

    #[test]
    fn title_copies_consume_utf8_bytes_from_one_allowance() {
        let label = || role_ref_for_name("desk", Some("é"));
        let mut budget = TitleBudget::new(4, || super::ApiError::internal("too large"));
        assert_eq!(budget.copy(label()).unwrap().title, "é");
        assert_eq!(budget.copy(label()).unwrap().title, "é");
        assert_eq!(budget.remaining, 0);
        assert!(budget.copy(label()).is_err());
    }

    #[test]
    fn membership_role_labels_preserve_builtins_and_the_custom_fallback() {
        for (name, title) in liberty_auth::builtin_role_labels() {
            let label = role_ref_for_name(name, None);
            assert_eq!(label.name, name);
            assert_eq!(label.title, title);
        }
        let anonymous = Role::Anonymous;
        let label = role_ref_for_name(anonymous.name(), None);
        assert_eq!(label.name, anonymous.name());
        assert_eq!(label.title, anonymous.title());
        let custom = role_ref_for_name("posts-only", None);
        assert_eq!(custom.name, "posts-only");
        assert_eq!(custom.title, "Posts-only");
    }
}
