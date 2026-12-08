//! PostgreSQL integration tests for `Store::access().system_groups()`
//! (`_.groups.<role>` virtual projection).

use liberty_core::{ProjectId, UserId};
use liberty_store::{
    NewProject, NewRole, SYSTEM_GROUP_TYPE, StoreError, is_system_group_id,
    reject_system_group_write,
};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::store;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn system_group_documents_list_role_grants_and_members(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool_opts.clone(), &connect);
    let project: ProjectId = "sgp1".parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            project.clone(),
            "Groups Test",
        ))
        .await
        .unwrap();
    store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &project,
            name: "qa",
            title: "QA",
            description: "",
            grants_json: r#"[{"filter":"_type == \"bug\"","permissions":["read","update"]}]"#,
        })
        .await
        .unwrap();

    let pool = pool_opts.connect_with(connect).await.unwrap();
    for (uid, email, name, role) in [
        ("u-zoe", "zoe@example.test", "Zoe", "administrator"),
        ("u-ada", "ada@example.test", "Ada", "administrator"),
        ("u-bob", "bob@example.test", "Bob", "qa"),
    ] {
        sqlx::query("INSERT INTO public.users (user_id, email, name) VALUES ($1, $2, $3)")
            .bind(uid)
            .bind(email)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO public.memberships (project_id, user_id, role_name) VALUES ($1, $2, $3)",
        )
        .bind(project.as_str())
        .bind(uid)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    }

    let groups = store
        .access()
        .system_groups()
        .list_for_project(&project)
        .await
        .unwrap();
    let ids: Vec<_> = groups.iter().map(|group| group.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "_.groups.administrator",
            "_.groups.contributor",
            "_.groups.developer",
            "_.groups.editor",
            "_.groups.qa",
            "_.groups.viewer",
        ]
    );

    let admin = groups
        .iter()
        .find(|group| group.role_name == "administrator")
        .unwrap();
    let admin_members: Vec<_> = admin.members.iter().map(UserId::as_str).collect();
    assert_eq!(admin_members, ["u-ada", "u-zoe"]);

    let body = admin.to_document_body().unwrap();
    let json: Value = serde_json::from_str(body.as_json()).unwrap();
    assert_eq!(json["_id"], "_.groups.administrator");
    assert_eq!(json["_type"], SYSTEM_GROUP_TYPE);
    assert_eq!(json["members"], serde_json::json!(["u-ada", "u-zoe"]));
    assert_eq!(
        json["grants"],
        serde_json::json!([{
            "filter": r#"_id in path("**")"#,
            "permissions": ["read", "create", "update", "history", "editHistory"]
        }])
    );

    let qa = store
        .access()
        .system_groups()
        .get(&project, "qa")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(qa.id, "_.groups.qa");
    assert_eq!(
        qa.members.iter().map(UserId::as_str).collect::<Vec<_>>(),
        ["u-bob"]
    );
    assert!(
        store
            .access()
            .system_groups()
            .get(&project, "nonexistent")
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn system_group_documents_are_not_client_writable() {
    for protected in [
        "_.groups.administrator",
        "_.groups.viewer",
        "_.groups.custom-role",
        "_.groups.",
    ] {
        assert!(is_system_group_id(protected), "{protected}");
        let err = reject_system_group_write(protected).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidDocument { ref id, .. } if id == protected),
            "{err:?}"
        );
    }
    for normal in ["post-1", "drafts.post-1", "_.releases.r1", "_.variants.v1"] {
        assert!(!is_system_group_id(normal), "{normal}");
        assert!(reject_system_group_write(normal).is_ok(), "{normal}");
    }
}
