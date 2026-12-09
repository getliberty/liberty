//! Grants: what an identity may do to which documents of a dataset, as the
//! rows `GET …/datasets/{ds}/acl` returns. Studio evaluates each `filter`
//! with groq-js to enable or disable editing.

pub use liberty_core::Permission;

use super::builtin::builtin_grants_for_role;
use crate::identity::Identity;
use crate::role::Role;

/// One grant: a GROQ filter over documents and the permissions it gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The GROQ filter selecting the documents.
    pub filter: String,
    /// What the grant allows on them, in Sanity's wire order.
    pub permissions: Vec<Permission>,
}

/// The grants of `identity` in a dataset (for built-in [`Role`] identities;
/// callers with a resolved [`CompiledGrants`](super::CompiledGrants) use
/// [`CompiledGrants::acl_rows`](super::CompiledGrants::acl_rows)).
pub fn dataset_grants(identity: &Identity) -> Vec<Grant> {
    match identity.role {
        Role::Anonymous => Vec::new(),
        role => builtin_grants_for_role(role)
            .into_iter()
            .map(|spec| Grant {
                filter: spec.filter,
                permissions: spec.permissions.iter().collect(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::User;

    #[test]
    fn acl_admin_allows_all_paths() {
        let admin = Identity {
            user: Some(User::dev("u1", "U", "u@example.test", "liberty-dev")),
            role: Role::Administrator,
            role_names: [].into(),
        };
        let grants = dataset_grants(&admin);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].filter, r#"_id in path("**")"#);
        let names: Vec<_> = grants[0].permissions.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            ["read", "create", "update", "history", "editHistory"]
        );
        assert_eq!(dataset_grants(&Identity::anonymous()), Vec::new());
    }
}
