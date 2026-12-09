//! Custom role compilation, invalid filter rejection, `$identity` binding,
//! and `ReadGrant` pushdown/evaluator agreement.

use std::sync::Arc;

use liberty_auth::{
    CompiledGrants, GrantError, GrantSpec, Identity, Permission, PermissionSet, RoleDefinition,
    RoleName,
};
use liberty_groq::Value;

use super::fixture::{default_scope, doc, obj, s, scope, user_identity};

use Permission::{Create, Read, Update};

#[test]
fn custom_role_filter_compiles_once() {
    let def = RoleDefinition {
        name: RoleName::new("blog_editor").unwrap(),
        title: "Blog Editor".to_owned(),
        grants: vec![GrantSpec {
            filter: r#"_type == "post" && !(_id in path("versions.**"))"#.to_owned(),
            permissions: PermissionSet::from_slice(&[Read, Create, Update]),
        }],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let shared = compiled.clone();
    let id = user_identity("u1");
    let ds = default_scope();

    for idx in 0..20 {
        let post = doc(&format!("post-{idx}"), "post");
        let version = doc(&format!("versions.r1.post-{idx}"), "post");
        let page = doc(&format!("page-{idx}"), "page");
        assert!(shared.allows(Read, &post, &id, &ds).unwrap());
        assert!(shared.allows(Update, &post, &id, &ds).unwrap());
        assert!(!shared.allows(Read, &version, &id, &ds).unwrap());
        assert!(!shared.allows(Read, &page, &id, &ds).unwrap());
    }
}

#[test]
fn invalid_grant_filter_is_typed_error_not_deny_all() {
    let bad_filters = [
        "",
        "   ",
        "_type ==",
        "_id in path(",
        "_type == $unknown_param",
        r#"*[_type == "post"]"#,
        r#"author->name == "ada""#,
        "(1, 2)",
    ];
    for filter in bad_filters {
        let def = RoleDefinition {
            name: RoleName::new("broken").unwrap(),
            title: "Broken".to_owned(),
            grants: vec![GrantSpec {
                filter: filter.to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            }],
        };
        let err = CompiledGrants::compile(&def).unwrap_err();
        assert!(
            matches!(err, GrantError::InvalidFilter { filter: ref f, .. } if f == filter),
            "expected GrantError::InvalidFilter for {filter:?}, got {err:?}"
        );
    }
}

#[test]
fn identity_param_binds_user_id() {
    let def = RoleDefinition {
        name: RoleName::new("own_docs").unwrap(),
        title: "Own Docs".to_owned(),
        grants: vec![
            GrantSpec {
                filter: "author._ref == $identity".to_owned(),
                permissions: PermissionSet::from_slice(&[Read, Update]),
            },
            GrantSpec {
                filter: "reviewer == identity()".to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            },
        ],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let alice = user_identity("user-alice");
    let bob = user_identity("user-bob");
    let anon = Identity::anonymous();

    let alice_doc = obj(&[
        ("_id", s("p1")),
        ("_type", s("post")),
        ("author", obj(&[("_ref", s("user-alice"))])),
        ("reviewer", s("user-bob")),
    ]);

    let ds = default_scope();
    assert!(compiled.allows(Read, &alice_doc, &alice, &ds).unwrap());
    assert!(compiled.allows(Update, &alice_doc, &alice, &ds).unwrap());
    assert!(compiled.allows(Read, &alice_doc, &bob, &ds).unwrap());
    assert!(!compiled.allows(Update, &alice_doc, &bob, &ds).unwrap());
    assert!(!compiled.allows(Read, &alice_doc, &anon, &ds).unwrap());

    let alice_read = compiled.read_grant(&alice, &ds).unwrap();
    let bob_read = compiled.read_grant(&bob, &ds).unwrap();
    let anon_read = compiled.read_grant(&anon, &ds).unwrap();
    assert!(alice_read.allows_doc(&alice_doc).unwrap());
    assert!(bob_read.allows_doc(&alice_doc).unwrap());
    assert!(!anon_read.allows_doc(&alice_doc).unwrap());
}

#[test]
fn dataset_scope_binds_sanity_project_and_dataset_in_grant_filters() {
    let def = RoleDefinition {
        name: RoleName::new("staging_only").unwrap(),
        title: "Staging Only".to_owned(),
        grants: vec![GrantSpec {
            filter: r#"_type == "post" && sanity::projectId() == "p1" && sanity::dataset() == "staging""#
                .to_owned(),
            permissions: PermissionSet::from_slice(&[Read, Permission::History, Create, Update]),
        }],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let id = user_identity("u1");
    let post = doc("post-1", "post");
    let staging = scope("p1", "staging");
    let prod = scope("p1", "production");
    let other_proj = scope("p2", "staging");

    assert!(compiled.allows(Read, &post, &id, &staging).unwrap());
    assert!(!compiled.allows(Read, &post, &id, &prod).unwrap());
    assert!(!compiled.allows(Read, &post, &id, &other_proj).unwrap());

    assert!(
        compiled
            .read_grant(&id, &staging)
            .unwrap()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        !compiled
            .read_grant(&id, &prod)
            .unwrap()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        compiled
            .history_grant(&id, &staging)
            .unwrap()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        !compiled
            .history_grant(&id, &prod)
            .unwrap()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        compiled
            .write_grants(&id, &staging)
            .unwrap()
            .create_grant()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        !compiled
            .write_grants(&id, &prod)
            .unwrap()
            .create_grant()
            .allows_doc(&post)
            .unwrap()
    );
    assert!(
        !compiled
            .write_grants(&id, &other_proj)
            .unwrap()
            .update_grant()
            .allows_doc(&post)
            .unwrap()
    );
}

#[test]
fn read_grant_pushdown_and_evaluator_agree() {
    let filter_sets: &[&[&str]] = &[
        &[r#"_id in path("**")"#],
        &[r#"_id in path("drafts.**") || _id in path("versions.**")"#],
        &[r#"_type == "post" && author._ref == $identity"#],
        &[r#"_type == "post" && !(_id in path("drafts.**"))"#],
        &[r#"_type == "post" && count(tags) > 0"#],
        &[r#"_type == "comment""#, "author._ref == $identity"],
        &[r#"_type == "post""#, "count(tags) > 1"],
        &["false"],
        &["true"],
    ];
    let docs = [
        obj(&[
            ("_id", s("p1")),
            ("_type", s("post")),
            ("author", obj(&[("_ref", s("u1"))])),
            ("tags", Value::Array(Arc::from([s("rust")]))),
        ]),
        obj(&[
            ("_id", s("drafts.p2")),
            ("_type", s("post")),
            ("author", obj(&[("_ref", s("u2"))])),
            ("tags", Value::Array(Arc::from([s("a"), s("b")]))),
        ]),
        obj(&[
            ("_id", s("versions.r1.p3")),
            ("_type", s("comment")),
            ("author", obj(&[("_ref", s("u1"))])),
            ("tags", Value::Array(Arc::from([]))),
        ]),
        obj(&[("_id", s("plain")), ("_type", s("page"))]),
        obj(&[("_id", s("bad..id")), ("_type", s("post"))]),
    ];
    let identities = [
        user_identity("u1"),
        user_identity("u2"),
        Identity::anonymous(),
    ];

    for filters in filter_sets {
        let def = RoleDefinition {
            name: RoleName::new("test_role").unwrap(),
            title: "Test".to_owned(),
            grants: filters
                .iter()
                .map(|f| GrantSpec {
                    filter: (*f).to_owned(),
                    permissions: PermissionSet::from_slice(&[Read]),
                })
                .collect(),
        };
        let compiled = CompiledGrants::compile(&def).unwrap();
        let ds = default_scope();
        for identity in &identities {
            let read_grant = compiled.read_grant(identity, &ds).unwrap();
            for doc in &docs {
                let direct = compiled.allows(Read, doc, identity, &ds).unwrap();
                let pushdown = read_grant.matches_pushdown(doc);
                let oracle = read_grant.allows_doc(doc).unwrap();
                if direct {
                    assert!(
                        pushdown,
                        "pushdown dropped allowed doc {doc:?} for filters {filters:?}"
                    );
                }
                assert_eq!(pushdown && oracle, direct);
                assert_eq!(oracle, direct);
            }
        }
    }
}
