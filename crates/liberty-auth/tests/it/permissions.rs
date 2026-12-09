//! Roles → permissions and `authorize`. The HTTP answers of the same
//! rules (401, 403, writes per id class): api `tests/it/write_access.rs`.

use liberty_auth::{AccessDenied, Identity, Permission, Role, User, authorize, dataset_grants};

const WRITE: &[Permission] = &[Permission::Create, Permission::Update];

fn signed_in(role: Role) -> Identity {
    Identity {
        user: Some(User::dev("u1", "U", "u@example.test", "test")),
        role,
        role_names: [].into(),
    }
}

#[test]
fn viewer_cannot_create_or_update() {
    let viewer = signed_in(Role::Viewer);
    assert_eq!(
        authorize(&viewer, WRITE),
        Err(AccessDenied::Missing(Permission::Create))
    );
    assert_eq!(
        authorize(&viewer, &[Permission::Update]),
        Err(AccessDenied::Missing(Permission::Update))
    );
    assert_eq!(
        authorize(&viewer, &[Permission::Read, Permission::History]),
        Ok(())
    );
}

#[test]
fn anonymous_write_is_refused_as_anonymous() {
    // The API answers this with 401 (api `write_access.rs`,
    // `anonymous_write_is_401`).
    assert_eq!(
        authorize(&Identity::anonymous(), WRITE),
        Err(AccessDenied::Anonymous)
    );
    assert_eq!(authorize(&Identity::anonymous(), &[]), Ok(()));
}

#[test]
fn editor_writes_and_reads_history_but_never_edits_it() {
    let editor = signed_in(Role::Editor);
    assert_eq!(authorize(&editor, WRITE), Ok(()));
    assert_eq!(authorize(&editor, &[Permission::History]), Ok(()));
    assert_eq!(
        authorize(&editor, &[Permission::EditHistory]),
        Err(AccessDenied::Missing(Permission::EditHistory))
    );
    assert_eq!(
        authorize(&signed_in(Role::Administrator), Permission::ALL),
        Ok(())
    );
}

#[test]
fn grants_list_each_roles_permissions() {
    let names = |role| -> Vec<&str> {
        dataset_grants(&signed_in(role))
            .iter()
            .flat_map(|grant| grant.permissions.iter().map(|p| p.as_str()))
            .collect()
    };
    assert_eq!(names(Role::Viewer), ["read", "history"]);
    assert_eq!(names(Role::Editor), ["read", "create", "update", "history"]);
    assert_eq!(
        names(Role::Administrator),
        ["read", "create", "update", "history", "editHistory"]
    );
}
