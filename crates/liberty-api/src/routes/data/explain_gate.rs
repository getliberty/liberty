//! Query `explain` gate (SEC-9): restricts SQL plan output to built-in project
//! administrators only. Human review: auth.

use liberty_auth::Identity;
use liberty_wire::Explain;

/// Permits `explain` only when `identity` is a built-in project administrator.
///
/// Non-administrators (anonymous, viewer, editor, developer, contributor, and
/// custom roles) receive no `explain` field and their query source does not
/// record SQL plans.
pub(crate) fn allow_explain(requested: Option<Explain>, identity: &Identity) -> Option<Explain> {
    requested.filter(|_| identity.is_administrator())
}

#[cfg(test)]
mod tests {
    use liberty_auth::{Identity, Role, RoleName, User};
    use liberty_wire::Explain;

    use super::allow_explain;

    fn user_with(role: Role, role_name: Option<&str>) -> Identity {
        Identity {
            user: Some(User::dev("u1", "U", "u@example.test", "test")),
            role,
            role_names: role_name
                .into_iter()
                .map(|n| RoleName::new(n).unwrap())
                .collect(),
        }
    }

    #[test]
    fn only_builtin_administrators_receive_explain() {
        let admin = user_with(Role::Administrator, None);
        let admin_named = user_with(Role::Administrator, Some("administrator"));
        assert_eq!(
            allow_explain(Some(Explain::WithResult), &admin),
            Some(Explain::WithResult)
        );
        assert_eq!(
            allow_explain(Some(Explain::Only), &admin_named),
            Some(Explain::Only)
        );
        assert_eq!(allow_explain(None, &admin), None);

        for denied in [
            Identity::anonymous(),
            user_with(Role::Editor, None),
            user_with(Role::Viewer, None),
            user_with(Role::Viewer, Some("contributor")),
            user_with(Role::Viewer, Some("custom-role")),
            // Defense in depth: even if a custom role name were paired with
            // Role::Administrator, `is_administrator()` rejects it.
            user_with(Role::Administrator, Some("custom-admin")),
        ] {
            assert_eq!(
                allow_explain(Some(Explain::WithResult), &denied),
                None,
                "{denied:?}"
            );
        }
    }
}
