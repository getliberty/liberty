//! Only instance administrators can discover human accounts across tenants.

use liberty_core::ManagementLimits;
use liberty_manage::{CallContext, Error, Mode, Outcome, Service};
use liberty_store::PrincipalKind;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, console, disable_user, mcp};

async fn list(service: &Service, caller: &CallContext, input: Value) -> Value {
    let Outcome::Applied(rows) = service
        .run_named(caller, "user.list", input, Mode::Apply, None)
        .await
        .unwrap()
    else {
        panic!("expected user page")
    };
    rows
}

#[sqlx::test(migrations = false)]
async fn directory_is_instance_only_and_pages_matches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let store = lake.store();
    let service = Service::for_store(&store, ManagementLimits::DEFAULT).unwrap();
    let ann = add_user(&lake, "ann", "boss@example.test").await;
    let bob = add_user(&lake, "bob", "staff@example.test").await;
    add_user(&lake, "cam", "retired@example.test").await;
    disable_user(&lake, "cam").await;
    seed_roles(&store).await;
    assert!(matches!(
        service
            .run_named(&console(&bob), "user.list", json!({}), Mode::Apply, None)
            .await,
        Err(Error::Forbidden { .. })
    ));
    assert!(matches!(
        service
            .run_named(&mcp(&ann), "user.list", json!({}), Mode::Apply, None)
            .await,
        Err(Error::NotOffered { .. })
    ));
    let ctx = console(&ann);
    let admins = list(&service, &ctx, json!({"adminsOnly":true})).await;
    assert_eq!(admins.as_array().unwrap().len(), 1);
    assert_eq!(admins[0]["userId"], "ann");
    assert_eq!(admins[0]["instanceAdmin"], true);
    assert!(admins[0]["grantedAt"].is_string());
    assert_eq!(admins[0]["grantedBy"], "operator");
    let page = list(&service, &ctx, json!({"after":"ann", "limit":1})).await;
    assert_eq!(
        page,
        json!([{
            "userId":"bob", "name":"bob", "email":"staff@example.test",
            "createdAt":page[0]["createdAt"], "disabledAt":null, "instanceAdmin":false,
            "grantedAt":null, "grantedBy":null, "organizationCount":1, "projectCount":2
        }])
    );
    assert_eq!(
        list(&service, &ctx, json!({"search":" STAFF@"})).await,
        page
    );
    assert_eq!(list(&service, &ctx, json!({"search":"%"})).await, json!([]));
    let last = list(&service, &ctx, json!({"after":"bob"})).await;
    assert_eq!(last[0]["userId"], "cam");
    assert!(last[0]["disabledAt"].is_string());
}

async fn seed_roles(store: &liberty_store::Store) {
    let access = store.access();
    access
        .instance_admins()
        .grant(PrincipalKind::User, "ann", "operator")
        .await
        .unwrap();
    let user = "bob".parse().unwrap();
    access
        .organization_memberships()
        .upsert(&"acme".parse().unwrap(), &user, "administrator")
        .await
        .unwrap();
    for id in ["p1", "p2"] {
        access
            .memberships()
            .upsert(&id.parse().unwrap(), &user, "administrator")
            .await
            .unwrap();
    }
}
