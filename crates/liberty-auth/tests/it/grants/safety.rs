//! Security regression tests for GROQ grant filter compilation and
//! evaluation (M5 Task G1 senior audit): fail-closed non-boolean constants,
//! trailing `//` comments, anonymous sentinel identity binding, and clock
//! function rejection.

use liberty_auth::{
    CompiledGrants, GrantError, GrantSpec, Identity, Permission, PermissionSet, RoleDefinition,
    RoleName,
};
use liberty_groq::Value;

use super::fixture::{default_scope, obj, s, user_identity};

use Permission::Read;

#[test]
fn non_boolean_constants_and_trailing_comments_never_fail_open() {
    let docs = [
        obj(&[("_id", s("p1")), ("_type", s("post"))]),
        obj(&[("_id", s("p2")), ("_type", s("page"))]),
        obj(&[("_id", s("drafts.p3")), ("_type", s("post"))]),
    ];
    let identities = [user_identity("u1"), Identity::anonymous()];

    for filter in [r#""post""#, "0", "1+2", "$identity"] {
        let def = RoleDefinition {
            name: RoleName::new("const_filter").unwrap(),
            title: "Const".to_owned(),
            grants: vec![GrantSpec {
                filter: filter.to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            }],
        };
        let compiled = CompiledGrants::compile(&def).unwrap();
        let ds = default_scope();
        for identity in &identities {
            let read_grant = compiled.read_grant(identity, &ds).unwrap();
            assert!(
                !read_grant.is_allow_all(),
                "filter {filter:?} must not produce allow_all for {identity:?}"
            );
            for doc in &docs {
                let direct = compiled.allows(Read, doc, identity, &ds).unwrap();
                let oracle = read_grant.allows_doc(doc).unwrap();
                assert!(!direct, "filter {filter:?} should not allow {doc:?}");
                assert_eq!(oracle, direct, "read_grant disagreed for {filter:?}");
            }
        }
    }

    let comment_def = RoleDefinition {
        name: RoleName::new("comment_filter").unwrap(),
        title: "Comment".to_owned(),
        grants: vec![GrantSpec {
            filter: "_type == \"post\" // only posts".to_owned(),
            permissions: PermissionSet::from_slice(&[Read]),
        }],
    };
    let compiled = CompiledGrants::compile(&comment_def).unwrap();
    let user = user_identity("u1");
    let ds = default_scope();
    let read_grant = compiled.read_grant(&user, &ds).unwrap();
    assert!(!read_grant.is_allow_all());
    assert!(read_grant.allows_doc(&docs[0]).unwrap());
    assert!(!read_grant.allows_doc(&docs[1]).unwrap());
    assert!(compiled.allows(Read, &docs[0], &user, &ds).unwrap());
    assert!(!compiled.allows(Read, &docs[1], &user, &ds).unwrap());
}

#[test]
fn anonymous_identity_never_matches_missing_or_null_author_fields() {
    let def = RoleDefinition {
        name: RoleName::new("own_docs").unwrap(),
        title: "Own Docs".to_owned(),
        grants: vec![
            GrantSpec {
                filter: "author._ref == $identity".to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            },
            GrantSpec {
                filter: "reviewer == identity()".to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            },
        ],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let anon = Identity::anonymous();
    let ds = default_scope();
    let read_grant = compiled.read_grant(&anon, &ds).unwrap();

    let docs = [
        obj(&[("_id", s("missing-both")), ("_type", s("post"))]),
        obj(&[
            ("_id", s("null-author")),
            ("_type", s("post")),
            ("author", Value::Null),
            ("reviewer", Value::Null),
        ]),
        obj(&[
            ("_id", s("null-ref")),
            ("_type", s("post")),
            ("author", obj(&[("_ref", Value::Null)])),
        ]),
    ];

    for doc in &docs {
        assert!(
            !compiled.allows(Read, doc, &anon, &ds).unwrap(),
            "anonymous caller must not match {doc:?}"
        );
        assert!(
            !read_grant.allows_doc(doc).unwrap(),
            "anonymous ReadGrant must not match {doc:?}"
        );
    }
}

#[test]
fn clock_functions_are_rejected_in_grant_filters() {
    for filter in [
        "_updatedAt < now()",
        r#"now() != """#,
        "dateTime(_updatedAt) < dateTime::now()",
        r#"false && now() > "2020-01-01T00:00:00Z""#,
    ] {
        let def = RoleDefinition {
            name: RoleName::new("timed").unwrap(),
            title: "Timed".to_owned(),
            grants: vec![GrantSpec {
                filter: filter.to_owned(),
                permissions: PermissionSet::from_slice(&[Read]),
            }],
        };
        let err = CompiledGrants::compile(&def).unwrap_err();
        assert!(
            matches!(
                err,
                GrantError::InvalidFilter {
                    filter: ref f,
                    ref reason,
                } if f == filter && reason.contains("now()")
            ),
            "expected clock rejection for {filter:?}, got {err:?}"
        );
    }
}
