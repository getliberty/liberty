//! Unit/integration tests for `CompiledGrants::write_grants` and
//! `liberty_auth::write_grants` (M5 Task G2b; human review: auth).

use liberty_auth::{
    CompiledGrants, GrantSpec, Identity, Permission, PermissionSet, Role, RoleDefinition, RoleName,
    builtin_compiled, builtin_definition, write_grants,
};
use liberty_store::{AddonProfile, WriteGrants};

use super::fixture::{default_scope, doc, obj, s, user_identity};

fn identity_with(id: &str, role: Role, role_name: Option<&str>) -> Identity {
    Identity {
        role,
        role_names: role_name
            .into_iter()
            .map(|n| RoleName::new(n).unwrap())
            .collect(),
        ..user_identity(id)
    }
}

#[test]
fn anonymous_and_unresolved_custom_roles_fail_closed() {
    let ds = default_scope();
    assert_eq!(
        write_grants(&Identity::anonymous(), &ds, None).unwrap(),
        WriteGrants::deny_all()
    );
    let custom = identity_with("u1", Role::Viewer, Some("deleted-custom"));
    assert_eq!(
        write_grants(&custom, &ds, None).unwrap(),
        WriteGrants::deny_all()
    );
}

#[test]
fn builtin_roles_produce_expected_write_grants() {
    let ds = default_scope();
    let admin = identity_with("u-adm", Role::Administrator, Some("administrator"));
    assert_eq!(
        write_grants(&admin, &ds, None).unwrap(),
        WriteGrants::allow_all()
    );

    let draft = doc("drafts.p1", "post");
    let version = doc("versions.r1.p1", "post");
    let published = doc("p1", "post");

    let editor = identity_with("u-ed", Role::Editor, Some("editor"));
    let editor_grants = write_grants(&editor, &ds, None).unwrap();
    for target in [&draft, &version, &published] {
        assert!(editor_grants.create_grant().allows_doc(target).unwrap());
        assert!(editor_grants.update_grant().allows_doc(target).unwrap());
    }
    assert!(editor_grants.edit_history_grant().is_deny_all());

    let viewer = identity_with("u-v", Role::Viewer, Some("viewer"));
    assert!(write_grants(&viewer, &ds, None).unwrap().is_deny_all());

    let contributor = identity_with("u-c", Role::Viewer, Some("contributor"));
    let contrib_grants = write_grants(&contributor, &ds, None).unwrap();
    assert!(contrib_grants.create_grant().allows_doc(&draft).unwrap());
    assert!(contrib_grants.update_grant().allows_doc(&version).unwrap());
    assert!(
        !contrib_grants
            .create_grant()
            .allows_doc(&published)
            .unwrap()
    );
    assert!(
        !contrib_grants
            .update_grant()
            .allows_doc(&published)
            .unwrap()
    );
    assert!(contrib_grants.edit_history_grant().is_deny_all());
}

#[test]
fn viewer_comments_addon_grants_only_comments() {
    let ds = default_scope();
    let viewer = identity_with("u-v", Role::Viewer, Some("viewer"));
    let def = builtin_definition("viewer")
        .unwrap()
        .with_addon(AddonProfile::Comments);
    let compiled = CompiledGrants::compile(&def).unwrap();
    let grants = write_grants(&viewer, &ds, Some(&compiled)).unwrap();
    let comment = doc("c1", "comment");
    let task = doc("t1", "tasks.task");
    assert!(grants.create_grant().allows_doc(&comment).unwrap());
    assert!(grants.update_grant().allows_doc(&comment).unwrap());
    assert!(!grants.create_grant().allows_doc(&task).unwrap());
    assert!(!grants.update_grant().allows_doc(&task).unwrap());
    assert!(grants.edit_history_grant().is_deny_all());
}

#[test]
fn custom_role_separates_create_update_and_edit_history() {
    let ds = default_scope();
    let def = RoleDefinition {
        name: RoleName::new("split-writer").unwrap(),
        title: "Split Writer".to_owned(),
        grants: vec![
            GrantSpec {
                filter: r#"_type == "article" && owner == $identity"#.to_owned(),
                permissions: PermissionSet::from_slice(&[Permission::Create]),
            },
            GrantSpec {
                filter: r#"_type == "article" && status == "open""#.to_owned(),
                permissions: PermissionSet::from_slice(&[Permission::Update]),
            },
            GrantSpec {
                filter: r#"_type == "ephemeral""#.to_owned(),
                permissions: PermissionSet::from_slice(&[Permission::EditHistory]),
            },
        ],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let id = identity_with("u-alice", Role::Viewer, Some("split-writer"));
    let grants = write_grants(&id, &ds, Some(&compiled)).unwrap();

    let own_art = obj(&[
        ("_id", s("a1")),
        ("_type", s("article")),
        ("owner", s("u-alice")),
        ("status", s("closed")),
    ]);
    let other_art = obj(&[
        ("_id", s("a2")),
        ("_type", s("article")),
        ("owner", s("u-bob")),
        ("status", s("open")),
    ]);
    let ephemeral = doc("e1", "ephemeral");

    assert!(grants.create_grant().allows_doc(&own_art).unwrap());
    assert!(!grants.create_grant().allows_doc(&other_art).unwrap());
    assert!(!grants.update_grant().allows_doc(&own_art).unwrap());
    assert!(grants.update_grant().allows_doc(&other_art).unwrap());
    assert!(grants.edit_history_grant().allows_doc(&ephemeral).unwrap());
    assert!(!grants.edit_history_grant().allows_doc(&own_art).unwrap());

    let admin = identity_with("u-adm", Role::Administrator, Some("administrator"));
    let admin_compiled = builtin_compiled("administrator")
        .unwrap()
        .write_grants(&admin, &ds)
        .unwrap();
    assert!(
        admin_compiled
            .create_grant()
            .allows_doc(&ephemeral)
            .unwrap()
    );
    assert!(
        admin_compiled
            .update_grant()
            .allows_doc(&ephemeral)
            .unwrap()
    );
    assert!(
        admin_compiled
            .edit_history_grant()
            .allows_doc(&ephemeral)
            .unwrap()
    );
}
