//! A project picker needs direct content memberships, independent of the
//! broader project directory a management administrator can read.

use std::net::SocketAddr;

use liberty_store::DEFAULT_ORGANIZATION;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{
    SCOPE, USER, discovery_flags, issuer, liberty, link_reader, prepare, restrict_to_posts, start,
    tool, url_of,
};

fn choices(addr: SocketAddr, token: &str, page: &Value) -> Value {
    let reply = tool(addr, token, "project_choices", page);
    let output = &reply["result"]["structuredContent"];
    assert_eq!(output["outcome"], "applied", "{reply}");
    output["result"].clone()
}

async fn move_custom_project(connect: PgConnectOptions) {
    let fixture = sqlx::PgPool::connect_with(connect).await.unwrap();
    sqlx::query(
        "INSERT INTO public.organizations (organization_id, name) VALUES ('other', 'Other')",
    )
    .execute(&fixture)
    .await
    .unwrap();
    sqlx::query("UPDATE public.projects SET organization_id = 'other' WHERE project_id = 'p3'")
        .execute(&fixture)
        .await
        .unwrap();
    fixture.close().await;
}

#[sqlx::test(migrations = false)]
async fn linked_project_choices_are_direct_even_for_administrators(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1", "p2", "p3"]);
    move_custom_project(connect.clone()).await;
    let store = link_reader(&db, pool, connect).await;
    restrict_to_posts(&db, "p3");
    let user = USER.parse().unwrap();
    store
        .access()
        .organization_memberships()
        .upsert(&DEFAULT_ORGANIZATION, &user, "administrator")
        .await
        .unwrap();
    liberty(&db, &["user", "grant-admin", "--user", USER]);

    let (keys, sign) = issuer();
    let (listener, addr) = start(&db, &discovery_flags(&keys)).await;
    let token = sign(SCOPE, None);
    let directory = tool(addr, &token, "project_list", &json!({}));
    let rows = directory["result"]["structuredContent"]["result"]
        .as_array()
        .unwrap();
    assert!(rows.iter().any(|row| row["id"] == "p2"), "{directory}");
    let first = json!({
        "id": "p1",
        "displayName": "p1",
        "organizationId": *DEFAULT_ORGANIZATION,
        "contentMcpPolicy": "drafts",
    });
    let custom = json!({
        "id": "p3",
        "displayName": "p3",
        "organizationId": "other",
        "contentMcpPolicy": "drafts",
    });
    assert_eq!(choices(addr, &token, &json!({"limit":1})), json!([first]));
    assert_eq!(
        choices(addr, &token, &json!({"after":"p1","limit":1})),
        json!([custom])
    );
    assert_eq!(choices(addr, &token, &json!({"after":"p3"})), json!([]));
    for (removed, remaining) in [("p1", json!([custom])), ("p3", json!([]))] {
        assert!(
            store
                .access()
                .memberships()
                .remove(&removed.parse().unwrap(), &user)
                .await
                .unwrap()
        );
        assert_eq!(choices(addr, &token, &json!({})), remaining);
    }
    listener.terminate().await;
}
