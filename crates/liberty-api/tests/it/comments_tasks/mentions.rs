//! Mention and assignee candidate resolution: `/projects/{id}` `members[]`,
//! `/users/{ids}` batch/single lookup with project isolation, and virtual
//! `*[_type == "system.group"]{members, grants}` query projection.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use liberty_auth::{AnyOf, SessionAuthenticator, SessionToken, TokenAuthenticator};
use liberty_core::{AclMode, AuthLimits, DatasetScope, ProjectId, Timestamp, UserId};
use liberty_store::{NewProject, NewSession, NewUser, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake;

pub(super) const P1_HOST: &str = "p1.localhost";
pub(super) const SYSTEM_GROUPS_QUERY: &str = "/v2025-02-19/data/query/d1?\
    query=*%5B_type%20%3D%3D%20%22system.group%22%5D%7B_id%2Cmembers%2Cgrants%7D%20%7C%20order(_id)";

struct MentionEnv {
    store: Store,
    server: TestServer,
}

impl MentionEnv {
    async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        let store = lake::store(
            pool,
            connect,
            &[r#"{"_id":"doc-1","_type":"article","title":"Hello"}"#],
        )
        .await;
        // Second project to verify tenant isolation of `/users/{ids}` and `system.group`.
        let p2: ProjectId = "p2".parse().unwrap();
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                p2.clone(),
                "Project Two".to_owned(),
            ))
            .await
            .unwrap();
        store
            .catalog()
            .create_dataset(
                &DatasetScope {
                    project: p2,
                    dataset: "d1".parse().unwrap(),
                },
                AclMode::Public,
                None,
                "u-seed",
            )
            .await
            .unwrap();

        let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
        let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
        let auth = Arc::new(AnyOf::new(sessions, tokens));
        let state = builder_with_store(store.clone())
            .auth(auth)
            .build()
            .unwrap();
        let server = spawn_server(state).await;
        Self { store, server }
    }

    async fn add_member(
        &self,
        project_id: &str,
        user_id: &str,
        name: &str,
        email: &str,
        role: &str,
    ) -> String {
        let project: ProjectId = project_id.parse().unwrap();
        let uid: UserId = user_id.parse().unwrap();
        self.store
            .access()
            .users()
            .create(NewUser {
                id: &uid,
                email,
                name,
                password_hash: None,
            })
            .await
            .unwrap();
        self.store
            .access()
            .memberships()
            .upsert(&project, &uid, role)
            .await
            .unwrap();
        let issued = SessionToken::generate();
        let digest = issued.sha256();
        self.store
            .access()
            .sessions()
            .create(NewSession {
                user: &uid,
                token_sha256: &digest,
                expires_at: future_timestamp(Duration::from_secs(3600)),
            })
            .await
            .unwrap();
        issued.expose().to_owned()
    }

    async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let header = token.map(|t| format!("Bearer {t}"));
        let headers: Vec<(&str, &str)> = header
            .iter()
            .map(|h| ("authorization", h.as_str()))
            .collect();
        let res = self.server.request("GET", P1_HOST, path, &headers).await;
        (res.status, res.json())
    }
}

fn future_timestamp(offset: Duration) -> Timestamp {
    let future = SystemTime::now()
        .checked_add(offset)
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    Timestamp::from_micros(i64::try_from(future.as_micros()).unwrap()).unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn mention_candidates_are_project_members(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = MentionEnv::new(pool, &connect).await;
    let alice_token = env
        .add_member(
            "p1",
            "u-alice",
            "Alice Admin",
            "alice@example.test",
            "administrator",
        )
        .await;
    let _bob_token = env
        .add_member("p1", "u-bob", "Bob Editor", "bob@example.test", "editor")
        .await;
    let _charlie_token = env
        .add_member(
            "p2",
            "u-charlie",
            "Charlie Other",
            "charlie@example.test",
            "administrator",
        )
        .await;

    // 1. `/projects/p1` returns only `p1`'s members (`u-alice`, `u-bob`), never `u-charlie`.
    let (status, project) = env
        .get("/v2025-02-19/projects/p1", Some(&alice_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{project}");
    let members = project["members"].as_array().expect("members array");
    let member_ids: Vec<&str> = members.iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(member_ids, ["u-alice", "u-bob"]);
    assert_eq!(members[0]["isCurrentUser"], json!(true));
    assert_eq!(members[0]["isRobot"], json!(false));
    assert_eq!(members[1]["isCurrentUser"], json!(false));
    assert_eq!(members[1]["role"], json!("editor"));

    // 2. `/users/{ids}` resolves all project members in request order and isolates other projects.
    let (status, batch) = env
        .get(
            "/v2021-06-07/users/u-bob,u-charlie,u-alice,u-missing",
            Some(&alice_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{batch}");
    assert_eq!(
        batch,
        json!([
            {
                "id": "u-bob",
                "sanityUserId": "u-bob",
                "displayName": "Bob Editor",
                "email": "bob@example.test"
            },
            {
                "id": "u-alice",
                "sanityUserId": "u-alice",
                "displayName": "Alice Admin",
                "email": "alice@example.test"
            }
        ])
    );

    // Single-id lookup for a co-member returns a single User object.
    let (status, single_bob) = env
        .get("/v2021-06-07/users/u-bob", Some(&alice_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{single_bob}");
    assert_eq!(
        single_bob,
        json!({
            "id": "u-bob",
            "sanityUserId": "u-bob",
            "displayName": "Bob Editor",
            "email": "bob@example.test"
        })
    );

    // Cross-project user lookup on `p1.localhost` must not leak `p2`'s member.
    let (status, cross_project) = env
        .get("/v2021-06-07/users/u-charlie", Some(&alice_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{cross_project}");
    assert_eq!(cross_project, json!([]));

    // 3. `*[_type == "system.group"]` returns projected role groups with member ids and grants.
    let (status, groups_res) = env.get(SYSTEM_GROUPS_QUERY, Some(&alice_token)).await;
    assert_eq!(status, StatusCode::OK, "{groups_res}");
    let groups = groups_res["result"].as_array().expect("groups result");
    assert_eq!(groups.len(), 5, "all 5 built-in roles: {groups_res}");
    let admin_group = groups
        .iter()
        .find(|g| g["_id"] == json!("_.groups.administrator"))
        .expect("administrator group");
    assert_eq!(admin_group["members"], json!(["u-alice"]));
    assert!(
        admin_group["grants"]
            .as_array()
            .is_some_and(|grants| !grants.is_empty()),
        "{admin_group}"
    );
    let editor_group = groups
        .iter()
        .find(|g| g["_id"] == json!("_.groups.editor"))
        .expect("editor group");
    assert_eq!(editor_group["members"], json!(["u-bob"]));

    // Anonymous callers must never see `system.group` member lists even on a public dataset.
    let (status, anon_groups) = env.get(SYSTEM_GROUPS_QUERY, None).await;
    assert_eq!(status, StatusCode::OK, "{anon_groups}");
    assert_eq!(anon_groups["result"], json!([]));

    // Ordinary unfiltered `*` scans must NOT be polluted by virtual `system.group` rows.
    let (status, all_docs) = env
        .get(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)._id&perspective=raw",
            Some(&alice_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{all_docs}");
    assert_eq!(all_docs["result"], json!(["doc-1"]));
}
