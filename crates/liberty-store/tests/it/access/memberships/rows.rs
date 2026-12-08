//! Integration tests for `Store::access().memberships()` (`public.memberships`).

use liberty_core::{ProjectId, UserId};
use liberty_store::{AccessError, NewProject, NewUser};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use crate::fixture;

fn uid(id: &str) -> UserId {
    id.parse().unwrap()
}

fn pid(id: &str) -> ProjectId {
    id.parse().unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn memberships_upsert_list_and_remove(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = fixture::store(pool, &connect);
    let p1 = pid("p1");
    let p2 = pid("p2");
    for (p, name) in [(&p1, "Project 1"), (&p2, "Project 2")] {
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                p.clone(),
                name.to_owned(),
            ))
            .await
            .unwrap();
    }

    let alice = uid("alice");
    let bob = uid("bob");
    for (id, email, name) in [
        (&alice, "alice@example.test", "Alice"),
        (&bob, "bob@example.test", "Bob"),
    ] {
        store
            .access()
            .users()
            .create(NewUser {
                id,
                email,
                name,
                password_hash: None,
            })
            .await
            .unwrap();
    }

    let memberships = store.access().memberships();
    let m1 = memberships.upsert(&p1, &alice, "viewer").await.unwrap();
    assert_eq!(m1.project, p1);
    assert_eq!(m1.user, alice);
    assert_eq!(m1.role_name, "viewer");

    // Upsert updates role in place.
    let m1_updated = memberships.upsert(&p1, &alice, "editor").await.unwrap();
    assert_eq!(m1_updated.role_name, "editor");
    assert_eq!(m1_updated.created_at, m1.created_at);

    memberships
        .upsert(&p1, &bob, "administrator")
        .await
        .unwrap();
    memberships
        .upsert(&p2, &alice, "contributor")
        .await
        .unwrap();

    assert_eq!(
        memberships.find(&p1, &alice).await.unwrap(),
        Some(m1_updated)
    );
    assert_eq!(memberships.find(&p2, &bob).await.unwrap(), None);

    let p1_list = memberships.list_for_project(&p1).await.unwrap();
    assert_eq!(p1_list.len(), 2);
    assert_eq!(p1_list[0].user, alice);
    assert_eq!(p1_list[1].user, bob);

    let alice_list = memberships.list_for_user(&alice).await.unwrap();
    assert_eq!(alice_list.len(), 2);
    assert_eq!(alice_list[0].project, p1);
    assert_eq!(alice_list[0].role_name, "editor");
    assert_eq!(alice_list[1].project, p2);
    assert_eq!(alice_list[1].role_name, "contributor");

    assert!(memberships.remove(&p1, &bob).await.unwrap());
    assert!(!memberships.remove(&p1, &bob).await.unwrap());
    assert_eq!(memberships.list_for_project(&p1).await.unwrap().len(), 1);

    // Foreign key violations map to typed errors.
    assert!(matches!(
        memberships.upsert(&p1, &uid("missing"), "editor").await,
        Err(AccessError::UserNotFound(_))
    ));
    assert!(matches!(
        memberships.upsert(&p1, &alice, "no-such-role").await,
        Err(AccessError::RoleNotFound { .. })
    ));
    assert!(matches!(
        memberships
            .upsert(&pid("missingproj"), &alice, "editor")
            .await,
        Err(AccessError::RoleNotFound { .. })
    ));
}

/// `list_for_projects`'s statement, as the store runs it.
const MEMBERSHIPS_IN_SQL: &str = include_str!("../../../../src/access/memberships_in.sql");

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn list_for_projects_reads_the_named_projects_through_a_project_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    for sql in [
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         SELECT 'p' || g, 'default', 'P' FROM generate_series(1, 200) g",
        "INSERT INTO public.users (user_id, email, name)
         SELECT 'u' || g, 'u' || g || '@example.test', 'U' FROM generate_series(1, 50) g",
        "INSERT INTO public.memberships (project_id, user_id, role_name)
         SELECT 'p' || p, 'u' || u, 'editor'
         FROM generate_series(1, 200) p, generate_series(1, 50) u",
        "ANALYZE public.projects, public.users, public.memberships",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }

    let named = [pid("p7"), pid("p42"), pid("p404")];
    let listed = store
        .access()
        .memberships()
        .list_for_projects(&named)
        .await
        .unwrap();
    assert_eq!(listed.len(), 100, "p7 and p42 hold 50 members each");
    assert!(listed.windows(2).all(|pair| {
        (pair[0].project.as_str(), pair[0].user.as_str())
            <= (pair[1].project.as_str(), pair[1].user.as_str())
    }));

    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) {MEMBERSHIPS_IN_SQL}"
    )))
    .bind(["p7", "p42", "p404"])
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let plan = plan.join("\n");
    // Both indexes lead with `project_id`; the planner picks either.
    let by_project = ["memberships_pkey", "memberships_role"];
    assert!(
        by_project.iter().any(|index| plan.contains(index)),
        "{plan}"
    );
    assert!(!plan.contains("Seq Scan"), "{plan}");
}
