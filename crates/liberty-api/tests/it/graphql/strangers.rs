//! A stranger to the project (a signed-in caller holding no role in it:
//! another project's member, owner decisions F6) reads a GraphQL API
//! exactly as an anonymous caller does (decision
//! `2026-12-18-session-admission-fix`; human review: auth): a private
//! dataset's API is 401 before it is found, so its schema can be neither
//! probed nor introspected, and a public dataset answers its published
//! documents.

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope, ProjectId};
use liberty_store::NewProject;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BLOG_DOCS, GrantGraphqlEnv, deploy_blog, graphql_post, send_json};
use crate::data::lake;

const INTROSPECT: &str = "{ __schema { queryType { name } } }";

/// `env` with a second project `p2` and a session of its administrator,
/// a stranger to `p1`.
async fn stranger(env: &GrantGraphqlEnv) -> String {
    let p2: ProjectId = "p2".parse().unwrap();
    env.store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(p2.clone(), "P2"))
        .await
        .unwrap();
    env.session_for_project(&p2, "u-other", "administrator")
        .await
}

#[sqlx::test]
async fn a_stranger_can_neither_probe_nor_introspect_a_private_api(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    let vault = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "vault".parse().unwrap(),
    };
    lake::dataset_in(&env.store, &vault, AclMode::Private).await;
    deploy_blog(&env.server, "vault", "default", &env.admin_token, false).await;
    let stranger = stranger(&env).await;
    let exec = "/v2023-08-01/graphql/vault/default";

    let member = send_json(&env.server, "HEAD", exec, Some(&env.admin_token), None).await;
    assert_eq!(member.status, StatusCode::OK, "a member finds the API");
    for (who, token) in [("anonymous", None), ("stranger", Some(stranger.as_str()))] {
        let head = send_json(&env.server, "HEAD", exec, token, None).await;
        assert_eq!(head.status, StatusCode::UNAUTHORIZED, "{who}: HEAD");
        let (status, body) = graphql_post(&env.server, exec, token, INTROSPECT, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{who}: {body}");
    }
}

#[sqlx::test]
async fn a_stranger_reads_a_public_api_as_anonymous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantGraphqlEnv::new(pool, &connect, BLOG_DOCS).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, false).await;
    let stranger = stranger(&env).await;
    let exec = "/v2023-08-01/graphql/d1/default";
    let query = "{ allPost(sort: [{ _id: ASC }]) { _id } }";

    let (status, anonymous) = graphql_post(&env.server, exec, None, query, None).await;
    assert_eq!(status, StatusCode::OK, "{anonymous}");
    assert_eq!(
        anonymous,
        json!({"data": {"allPost": [{"_id": "post-1"}, {"_id": "post-2"}]}})
    );
    let (status, seen) = graphql_post(&env.server, exec, Some(&stranger), query, None).await;
    assert_eq!((status, seen), (StatusCode::OK, anonymous));
}

#[sqlx::test]
async fn zero_read_custom_role_cannot_probe_or_introspect_a_private_api(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    let vault = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "vault".parse().unwrap(),
    };
    lake::dataset_in(&env.store, &vault, AclMode::Private).await;
    deploy_blog(&env.server, "vault", "default", &env.admin_token, false).await;

    // Member of p1 with read access only on `d1`, zero read access on `vault`.
    env.create_role(
        "d1-only",
        "D1 Only",
        r#"[{"filter":"sanity::dataset() == \"d1\"","permissions":["read"]}]"#,
    )
    .await;
    let d1_only_tok = env.session_for("u-d1-only", "d1-only").await;
    let exec = "/v2023-08-01/graphql/vault/default";

    let head = send_json(&env.server, "HEAD", exec, Some(&d1_only_tok), None).await;
    assert_eq!(head.status, StatusCode::FORBIDDEN, "HEAD must be refused");
    let (status, body) =
        graphql_post(&env.server, exec, Some(&d1_only_tok), INTROSPECT, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "introspection must be refused: {body}"
    );
}
