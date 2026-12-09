//! Built-in role translation table tests. Human review: grants.

use liberty_auth::{
    CompiledGrants, Grant, GrantSpec, Permission, PermissionSet, addon_grants_for_role,
    builtin_definition,
};
use liberty_store::{AddonProfile, decode_stored_grants, encode_stored_grants};

use super::fixture::{default_scope, doc, user_identity};

use Permission::{Create, EditHistory, History, Read, Update};

type ExpectedGrant = (&'static str, &'static [Permission]);
const CONTRIBUTOR: &[ExpectedGrant] = &[
    (r#"_id in path("**")"#, &[Read, History]),
    (
        r#"_id in path("drafts.**") || _id in path("versions.**")"#,
        &[Create, Update],
    ),
    (r#"_type == "sanity.imageAsset""#, &[Create]),
    (r#"_type == "sanity.fileAsset""#, &[Create]),
];

/// Encodes and checks every one of the 6 rows of M5 plan G1's translation table
/// (human review: grants).
#[test]
fn builtin_roles_match_the_translation_table() {
    let rows: [(&str, &str, Vec<ExpectedGrant>); 5] = [
        (
            "administrator",
            "Administrator",
            vec![(
                r#"_id in path("**")"#,
                &[Read, Create, Update, History, EditHistory],
            )],
        ),
        (
            "editor",
            "Editor",
            vec![(r#"_id in path("**")"#, &[Read, Create, Update, History])],
        ),
        (
            "developer",
            "Developer",
            vec![(r#"_id in path("**")"#, &[Read, Create, Update, History])],
        ),
        ("contributor", "Contributor", CONTRIBUTOR.to_vec()),
        (
            "viewer",
            "Viewer",
            vec![(r#"_id in path("**")"#, &[Read, History])],
        ),
    ];

    for (name, title, expected_grants) in rows {
        let def = builtin_definition(name).unwrap();
        assert_eq!(def.name.as_str(), name);
        assert_eq!(def.title, title);
        let expected: Vec<GrantSpec> = expected_grants
            .into_iter()
            .map(|(filter, perms)| GrantSpec {
                filter: filter.to_owned(),
                permissions: PermissionSet::from_slice(perms),
            })
            .collect();
        assert_eq!(def.grants, expected, "role {name}");
    }

    assert_eq!(
        addon_grants_for_role("viewer", AddonProfile::Comments),
        vec![GrantSpec {
            filter: r#"_type == "comment""#.to_owned(),
            permissions: PermissionSet::from_slice(&[Create, Update]),
        }]
    );
}

#[test]
fn administrator_grants_everything() {
    let compiled = CompiledGrants::compile(&builtin_definition("administrator").unwrap()).unwrap();
    let id = user_identity("admin-1");
    let ds = default_scope();
    for target in [
        doc("post-1", "post"),
        doc("drafts.post-1", "post"),
        doc("versions.r1.post-1", "post"),
    ] {
        for &permission in Permission::ALL {
            assert!(
                compiled.allows(permission, &target, &id, &ds).unwrap(),
                "administrator should have {permission} on {target:?}"
            );
        }
    }
}

#[test]
fn viewer_grants_read_and_history_only() {
    let compiled = CompiledGrants::compile(&builtin_definition("viewer").unwrap()).unwrap();
    let id = user_identity("viewer-1");
    let ds = default_scope();
    for target in [doc("post-1", "post"), doc("drafts.post-1", "post")] {
        assert!(compiled.allows(Read, &target, &id, &ds).unwrap());
        assert!(compiled.allows(History, &target, &id, &ds).unwrap());
        assert!(!compiled.allows(Create, &target, &id, &ds).unwrap());
        assert!(!compiled.allows(Update, &target, &id, &ds).unwrap());
        assert!(!compiled.allows(EditHistory, &target, &id, &ds).unwrap());
    }
}

#[test]
fn contributor_can_create_but_cannot_edit_asset_documents() {
    let compiled = CompiledGrants::compile(&builtin_definition("contributor").unwrap()).unwrap();
    let identity = user_identity("contrib-1");
    let ds = default_scope();
    for ty in ["sanity.imageAsset", "sanity.fileAsset"] {
        let asset = doc("asset-1", ty);
        assert!(compiled.allows(Create, &asset, &identity, &ds).unwrap());
        for denied in [Update, EditHistory] {
            assert!(!compiled.allows(denied, &asset, &identity, &ds).unwrap());
        }
    }
    let other = doc("asset-2", "sanity.videoAsset");
    assert!(!compiled.allows(Create, &other, &identity, &ds).unwrap());
}

#[test]
fn contributor_writes_drafts_and_versions_not_published() {
    let compiled = CompiledGrants::compile(&builtin_definition("contributor").unwrap()).unwrap();
    let id = user_identity("contrib-1");
    let ds = default_scope();
    let published = doc("post-1", "post");
    let draft = doc("drafts.post-1", "post");
    let version = doc("versions.r1.post-1", "post");

    for target in [&published, &draft, &version] {
        assert!(compiled.allows(Read, target, &id, &ds).unwrap());
        assert!(compiled.allows(History, target, &id, &ds).unwrap());
        assert!(!compiled.allows(EditHistory, target, &id, &ds).unwrap());
    }
    assert!(!compiled.allows(Create, &published, &id, &ds).unwrap());
    assert!(!compiled.allows(Update, &published, &id, &ds).unwrap());
    for target in [&draft, &version] {
        assert!(compiled.allows(Create, target, &id, &ds).unwrap());
        assert!(compiled.allows(Update, target, &id, &ds).unwrap());
    }
}

#[test]
fn viewer_may_comment_on_the_comments_addon() {
    let def = builtin_definition("viewer")
        .unwrap()
        .with_addon(AddonProfile::Comments);
    let compiled = CompiledGrants::compile(&def).unwrap();
    let id = user_identity("viewer-1");
    let ds = default_scope();
    let comment = doc("c1", "comment");
    let task = doc("t1", "tasks.task");

    assert!(compiled.allows(Read, &comment, &id, &ds).unwrap());
    assert!(compiled.allows(Create, &comment, &id, &ds).unwrap());
    assert!(compiled.allows(Update, &comment, &id, &ds).unwrap());
    assert!(!compiled.allows(EditHistory, &comment, &id, &ds).unwrap());

    assert!(compiled.allows(Read, &task, &id, &ds).unwrap());
    assert!(!compiled.allows(Create, &task, &id, &ds).unwrap());
    assert!(!compiled.allows(Update, &task, &id, &ds).unwrap());
}

#[test]
fn acl_rows_equal_role_grants() {
    let def = builtin_definition("contributor").unwrap();
    let compiled = CompiledGrants::compile(&def).unwrap();
    let expected: Vec<_> = CONTRIBUTOR
        .iter()
        .map(|&(filter, permissions)| Grant {
            filter: filter.to_owned(),
            permissions: permissions.to_vec(),
        })
        .collect();
    assert_eq!(compiled.acl_rows(), expected);
}

#[test]
fn edit_history_permission_round_trips() {
    assert_eq!(EditHistory.as_str(), "editHistory");
    assert_eq!("editHistory".parse::<Permission>().unwrap(), EditHistory);
    let spec = GrantSpec {
        filter: r#"_id in path("**")"#.to_owned(),
        permissions: PermissionSet::from_slice(&[Read, EditHistory]),
    };
    let encoded = encode_stored_grants(&[spec.to_stored()]).unwrap();
    let decoded = decode_stored_grants("roles.grants", &encoded).unwrap();
    let restored = GrantSpec::from_stored(&decoded[0]).unwrap();
    assert_eq!(restored, spec);
    assert!(restored.permissions.contains(EditHistory));
}
