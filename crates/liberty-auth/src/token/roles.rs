//! Role resolution for robot-backed tokens (`public.robot_memberships`),
//! sharing the single role parser (`crate::role::parse_stored_role`) with
//! `SessionAuthenticator`.

use std::sync::Arc;

use crate::authenticator::AuthError;
use crate::grants::RoleName;
use crate::role::{Role, parse_stored_role};

/// Validate every assignment. Sort once per credential load (O(r log r))
/// so input order cannot affect the tier, ACL order or cached identity.
pub(super) fn resolve_roles(roles: &[String]) -> Result<(Role, Arc<[RoleName]>), AuthError> {
    let parse = |raw: &String| {
        parse_stored_role("robot_memberships.role_names", raw).map_err(AuthError::Lookup)
    };
    if let [raw] = roles {
        let single = parse(raw)?;
        let tier = single.robot_tier();
        return Ok((tier, Arc::from([single.name])));
    }
    let mut parsed = roles.iter().map(parse).collect::<Result<Vec<_>, _>>()?;
    parsed.sort_unstable_by(|a, b| {
        b.precedence
            .cmp(&a.precedence)
            .then_with(|| a.name.cmp(&b.name))
    });
    parsed.dedup_by(|a, b| a.name == b.name);
    let selected = parsed.first().ok_or(AuthError::SessionNotFound)?;
    // The highest tier governs project operations. Every name still
    // contributes document grants, including custom roles.
    let tier = selected.robot_tier();
    Ok((tier, parsed.into_iter().map(|role| role.name).collect()))
}

#[cfg(test)]
mod tests {
    use liberty_store::StoreError;

    use super::*;

    fn resolve(names: &[&str]) -> (Role, String) {
        let input: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
        let (role, names) = resolve_roles(&input).unwrap();
        (role, names.first().unwrap().as_str().to_owned())
    }

    #[test]
    fn custom_role_preserves_validated_name() {
        assert_eq!(
            resolve(&["custom-role"]),
            (Role::Viewer, "custom-role".to_owned())
        );
    }

    #[test]
    fn precedence_is_order_independent_for_same_coarse_tier() {
        assert_eq!(
            resolve(&["viewer", "contributor"]),
            (Role::Viewer, "contributor".to_owned())
        );
        assert_eq!(
            resolve(&["contributor", "viewer"]),
            (Role::Viewer, "contributor".to_owned())
        );
        assert_eq!(
            resolve(&["editor", "developer"]),
            (Role::Editor, "developer".to_owned())
        );
        assert_eq!(
            resolve(&["developer", "editor"]),
            (Role::Editor, "developer".to_owned())
        );
    }

    #[test]
    fn administrator_overrides_viewer_and_custom_roles() {
        assert_eq!(
            resolve(&["viewer", "administrator"]),
            (Role::Administrator, "administrator".to_owned())
        );
        assert_eq!(
            resolve(&["custom-role", "administrator"]),
            (Role::Administrator, "administrator".to_owned())
        );
        assert_eq!(
            resolve(&["administrator", "custom-role"]),
            (Role::Administrator, "administrator".to_owned())
        );
    }

    #[test]
    fn syntactically_invalid_role_is_lookup_error() {
        for bad in ["", "bad.role", "has space"] {
            let result = resolve_roles(&[bad.to_owned()]);
            assert!(
                matches!(
                    result,
                    Err(AuthError::Lookup(StoreError::InvalidStoredValue { .. }))
                ),
                "{bad:?} -> {result:?}"
            );
        }
    }
}
