//! Organization membership tests (`public.organization_memberships`,
//! `0024_access.sql`) and single-round-trip user membership resolution.

use liberty_core::{OrganizationId, ProjectId, UserId};
use liberty_store::{AccessError, NewProject, NewUser};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn organization_memberships_crud_and_single_query_resolution(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool_opts, &connect);
    let pool = PgPool::connect_with(connect).await.unwrap();
    sqlx::query("INSERT INTO public.organizations (organization_id, name) VALUES ('acme', 'Acme')")
        .execute(&pool)
        .await
        .unwrap();
    let acme: OrganizationId = "acme".parse().unwrap();
    let missing_org: OrganizationId = "missing".parse().unwrap();
    let p1: ProjectId = "p1".parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject {
            id: p1.clone(),
            organization: acme.clone(),
            display_name: "P1".to_owned(),
            features: Vec::new(),
        })
        .await
        .unwrap();

    let alice: UserId = "alice".parse().unwrap();
    let missing_user: UserId = "nobody".parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &alice,
            email: "alice@example.test",
            name: "Alice",
            password_hash: None,
        })
        .await
        .unwrap();

    let org_members = store.access().organization_memberships();
    assert!(matches!(
        org_members.upsert(&missing_org, &alice, "member").await,
        Err(AccessError::OrganizationNotFound(_))
    ));
    assert!(matches!(
        org_members.upsert(&acme, &missing_user, "member").await,
        Err(AccessError::UserNotFound(_))
    ));

    let inserted = org_members.upsert(&acme, &alice, "member").await.unwrap();
    assert_eq!(inserted.role_name, "member");
    let promoted = org_members
        .upsert(&acme, &alice, "administrator")
        .await
        .unwrap();
    assert_eq!(promoted.role_name, "administrator");

    assert_eq!(
        org_members
            .find(&acme, &alice)
            .await
            .unwrap()
            .unwrap()
            .role_name,
        "administrator"
    );
    assert_eq!(
        org_members
            .list_for_organization(&acme)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(org_members.list_for_user(&alice).await.unwrap().len(), 1);

    // Combine with a project membership and resolve both in one query.
    store
        .access()
        .memberships()
        .upsert(&p1, &alice, "editor")
        .await
        .unwrap();
    let resolved = store
        .access()
        .resolve_user_memberships(&alice)
        .await
        .unwrap();
    assert!(!resolved.is_instance_admin);
    assert_eq!(resolved.organizations.len(), 1);
    assert_eq!(resolved.organizations[0].organization, acme);
    assert_eq!(resolved.organizations[0].role_names, ["administrator"]);
    assert_eq!(resolved.projects.len(), 1);
    assert_eq!(resolved.projects[0].project, p1);
    assert_eq!(resolved.projects[0].role_names, ["editor"]);

    // Disabling the user immediately strips memberships and instance-admin standing.
    store
        .access()
        .instance_admins()
        .grant(liberty_store::PrincipalKind::User, alice.as_str(), "ops")
        .await
        .unwrap();
    assert!(
        store
            .access()
            .resolve_user_memberships(&alice)
            .await
            .unwrap()
            .is_instance_admin
    );
    store.access().users().disable(&alice).await.unwrap();
    let disabled = store
        .access()
        .resolve_user_memberships(&alice)
        .await
        .unwrap();
    assert!(!disabled.is_instance_admin);
    assert_eq!(disabled.organizations, []);
    assert_eq!(disabled.projects, []);

    assert!(org_members.remove(&acme, &alice).await.unwrap());
    assert!(!org_members.remove(&acme, &alice).await.unwrap());
}
