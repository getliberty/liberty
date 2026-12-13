//! Comments addon setup happy paths, limit error, dataset listing filters, and
//! feature flags (`POST /v{v}/comments/{dataset}/setup`; M5 Task C1).

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use liberty_store::{DEFAULT_ORGANIZATION, NewProject};
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST, dataset_in, server, store};

pub(super) const SETUP_D1: &str = "/v2025-02-19/comments/d1/setup";

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn setup_creates_ds_comments_with_profile_and_addon_for(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let srv = server(store(pool, &connect, &[]).await).await;

    // Non-POST methods keep returning 501.
    let get = srv.request("GET", HOST, SETUP_D1, &[ADMIN]).await;
    assert_eq!(get.status, StatusCode::NOT_IMPLEMENTED);

    let created = srv.send("POST", HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    assert_eq!(
        created.json(),
        json!({"datasetName": "d1-comments", "response": "ok"})
    );

    // Addon dataset works for normal mutate and query.
    let comment =
        json!({"mutations": [{"create": {"_id": "c1", "_type": "comment", "message": "hello"}}]});
    let mutated = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1-comments",
            &[ADMIN],
            &comment.to_string(),
        )
        .await;
    assert_eq!(mutated.status, StatusCode::OK, "{:?}", mutated.body);

    let queried = srv
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/query/d1-comments?query=*[_type==%22comment%22]{_id,message}",
            &[ADMIN],
        )
        .await;
    assert_eq!(queried.status, StatusCode::OK, "{:?}", queried.body);
    assert_eq!(
        queried.json()["result"],
        json!([{"_id": "c1", "message": "hello"}])
    );

    // Addon dataset is private: anonymous queries see zero documents.
    let anon = srv
        .get(
            HOST,
            "/v2025-02-19/data/query/d1-comments?query=*[_type==%22comment%22]",
        )
        .await;
    assert_eq!(anon.status, StatusCode::OK);
    assert_eq!(anon.json()["result"], json!([]));
}

/// The hosted API answers a second setup with the same 200 (fixture
/// `comments-setup`), so Studio's racing setups all succeed.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn second_setup_is_200_with_the_same_body(pool: PgPoolOptions, connect: PgConnectOptions) {
    let srv = server(store(pool, &connect, &[]).await).await;
    let first = srv.send("POST", HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);

    let second = srv.send("POST", HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(second.status, StatusCode::OK, "{:?}", second.body);
    assert_eq!(second.json(), first.json());
    assert_eq!(
        second.json(),
        json!({"datasetName": "d1-comments", "response": "ok"})
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn setup_missing_parent_is_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let srv = server(store(pool, &connect, &[]).await).await;
    let missing = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/comments/nope/setup",
            &[ADMIN],
            "",
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{:?}", missing.body);
    assert_eq!(
        missing.json()["message"],
        json!("Dataset \"nope\" not found for project ID \"p1\"")
    );
}

async fn names_at(srv: &TestServer, path: &str) -> Vec<String> {
    let response = srv.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(
        response.status,
        StatusCode::OK,
        "{path}: {:?}",
        response.body
    );
    response
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn datasets_list_filters_by_profile_and_addon_for(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let st = store(pool, &connect, &[]).await;
    let d2 = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&st, &d2, AclMode::Public).await;
    let srv = server(st).await;

    let setup = srv.send("POST", HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);

    for base in ["/v2025-02-19/projects/p1/datasets", "/v2025-02-19/datasets"] {
        assert_eq!(names_at(&srv, base).await, ["d1", "d2"], "{base}");
        assert_eq!(
            names_at(&srv, &format!("{base}?datasetProfile=content")).await,
            ["d1", "d2"],
            "{base}"
        );
        assert_eq!(
            names_at(&srv, &format!("{base}?datasetProfile=content&addonFor=d1")).await,
            Vec::<String>::new(),
            "{base}"
        );
        assert_eq!(
            names_at(&srv, &format!("{base}?datasetProfile=comments")).await,
            ["d1-comments"],
            "{base}"
        );
        assert_eq!(
            names_at(&srv, &format!("{base}?datasetProfile=comments&addonFor=d2")).await,
            Vec::<String>::new(),
            "{base}"
        );
        assert_eq!(
            names_at(&srv, &format!("{base}?addonFor=d1")).await,
            ["d1-comments"],
            "{base}"
        );
        assert_eq!(
            names_at(&srv, &format!("{base}?datasetProfile=unknown")).await,
            Vec::<String>::new(),
            "{base}"
        );

        let addon_res = srv
            .request(
                "GET",
                HOST,
                &format!("{base}?datasetProfile=comments&addonFor=d1"),
                &[ADMIN],
            )
            .await;
        assert_eq!(addon_res.status, StatusCode::OK, "{base}");
        let items: Vec<Value> = serde_json::from_value(addon_res.json()).unwrap();
        assert_eq!(items.len(), 1, "{base}: {items:?}");
        assert_eq!(items[0]["name"], json!("d1-comments"));
        assert_eq!(items[0]["datasetProfile"], json!("comments"));
        // The hosted listing reads `null` here (fixture `comments-setup`).
        assert_eq!(items[0]["addonFor"], json!(null));
        assert_eq!(items[0]["aclMode"], json!("private"));
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn features_list_studio_comments_and_sanity_tasks_when_enabled(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let st = store(pool, &connect, &[]).await;
    st.catalog()
        .upsert_project(&NewProject {
            id: "p1".parse().unwrap(),
            organization: DEFAULT_ORGANIZATION.clone(),
            display_name: "P1".to_owned(),
            features: vec![
                "studioComments".to_owned(),
                "privateDataset".to_owned(),
                "sanityTasks".to_owned(),
                "privateDataset".to_owned(),
            ],
        })
        .await
        .unwrap();
    st.catalog()
        .upsert_project(&NewProject {
            id: "p2".parse().unwrap(),
            organization: DEFAULT_ORGANIZATION.clone(),
            display_name: "P2".to_owned(),
            features: Vec::new(),
        })
        .await
        .unwrap();
    let srv = server(st).await;

    let enabled = srv
        .request("GET", HOST, "/v2025-02-19/features", &[ADMIN])
        .await;
    assert_eq!(enabled.status, StatusCode::OK);
    assert_eq!(
        enabled.json(),
        json!(["studioComments", "privateDataset", "sanityTasks"])
    );

    let disabled = srv
        .request("GET", "p2.localhost", "/v2025-02-19/features", &[ADMIN])
        .await;
    assert_eq!(disabled.status, StatusCode::OK);
    assert_eq!(disabled.json(), json!(["privateDataset"]));
}
