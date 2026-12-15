//! An operator-linked local user, a temporary public JWKS and the real MCP
//! HTTP listener. Issuer and resource URLs are identifiers only.

mod choices;
mod content;
mod content_policy;
mod rotation;
mod sign_in;
mod spec;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use jsonwebtoken::get_current_timestamp;
use liberty_auth::{SessionAuthenticator, SessionToken, TokenAuthenticator, data_plane};
use liberty_core::AuthLimits;
use liberty_store::{NewSession, NewUser, Store, StoreOptions};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::NamedTempFile;
use ureq::{
    Body,
    http::{Response, StatusCode},
};

use super::http::{HOST, post, start};
use super::{create, liberty, prepare, url_of};

const ISSUER: &str = "https://issuer.example.test";
const CLIENT: &str = "test-reader";
const SUBJECT: &str = "provider-subject";
const USER: &str = "u-reader";
const CONTENT_SCOPE: &str = "liberty.content.read";
const CUSTOM_ROLE: &str = "filtered-reader";
const SCOPE: &str = "liberty.project.read";
const METADATA: &str = "/.well-known/oauth-protected-resource/mcp";

fn resource() -> String {
    format!("https://{HOST}/mcp")
}

/// Publish only the public key. Keep the matching signer in this test process.
fn issuer() -> (NamedTempFile, impl Fn(&str, Option<&str>) -> String) {
    let signer = liberty_auth::TestIssuer::new("integration").unwrap();
    let keys = NamedTempFile::new().unwrap();
    std::io::Write::write_all(&mut keys.as_file(), &signer.jwks()).unwrap();
    (keys, move |scope, project| {
        let now = get_current_timestamp();
        let mut claims = json!({"iss":ISSUER,"aud":resource(),"sub":SUBJECT,"client_id":CLIENT,
            "jti":uuid::Uuid::new_v4().to_string(),"iat":now,"exp":now+300,"scope":scope});
        if let Some(id) = project {
            claims["liberty_project_id"] = json!(id);
        }
        signer.sign("at+jwt", &claims).unwrap()
    })
}

fn tool(addr: SocketAddr, token: &str, name: &str, arguments: &Value) -> Value {
    let params = json!({"name":name, "arguments":arguments});
    let mut response = post(addr, HOST, Some(token), &params);
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
}

fn restrict_to_posts(db: &str, project: &str) {
    set_read_filter(db, project, r#"_type == "post""#);
    grant_role(db, project, CUSTOM_ROLE);
}

fn set_read_filter(db: &str, project: &str, filter: &str) {
    let grants = json!([{"filter":filter, "permissions":["read"]}]);
    liberty(
        db,
        &[
            "role",
            "set",
            "--project",
            project,
            "--name",
            CUSTOM_ROLE,
            "--title",
            "Filtered reader",
            "--grants",
            &grants.to_string(),
        ],
    );
}

fn issuer_flags(keys: &NamedTempFile) -> [&str; 4] {
    [
        "--oauth-issuer",
        ISSUER,
        "--oauth-jwks",
        keys.path().to_str().unwrap(),
    ]
}

fn content_flags(keys: &NamedTempFile) -> Vec<&str> {
    let mut flags = vec!["--oauth-content-client", CLIENT];
    flags.extend(issuer_flags(keys));
    flags
}

/// Issue a local session for the same account the issuer linked. Both
/// transports see the exact same role definitions in the fixture database.
async fn http_reader(store: Store) -> (TestServer, SessionToken) {
    let limits = AuthLimits::DEFAULT;
    let token = SessionToken::generate();
    store
        .access()
        .sessions()
        .create(NewSession {
            user: &USER.parse().unwrap(),
            token_sha256: &token.sha256(),
            expires_at: (time::OffsetDateTime::now_utc() + limits.session_ttl)
                .try_into()
                .unwrap(),
        })
        .await
        .unwrap();
    let sessions = Arc::new(SessionAuthenticator::new(store.clone(), &limits));
    let tokens = Arc::new(TokenAuthenticator::new(store.catalog().clone(), &limits));
    let state = builder_with_store(store)
        .auth(Arc::new(data_plane(&sessions, &tokens)))
        .build()
        .unwrap();
    (spawn_server(state).await, token)
}

fn discovery_flags(keys: &NamedTempFile) -> Vec<&str> {
    let mut flags = vec!["--projects"];
    flags.extend(issuer_flags(keys));
    flags
}

fn check_metadata(addr: SocketAddr, scope: &str) {
    let mut response = ureq::get(&format!("http://{addr}{METADATA}"))
        .header("Host", HOST)
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let metadata: Value =
        serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(metadata["resource"], resource());
    assert_eq!(metadata["authorization_servers"], json!([ISSUER]));
    assert_eq!(metadata["scopes_supported"], json!([scope]));
    assert_eq!(metadata["bearer_methods_supported"], json!(["header"]));
}

fn list(addr: SocketAddr, token: Option<&str>) -> Response<Body> {
    post(
        addr,
        HOST,
        token,
        &json!({"name":"project_list","arguments":{}}),
    )
}

fn challenge(response: &Response<Body>, expected: StatusCode, error: Option<&str>) {
    spec::expect_challenge(response, (HOST, SCOPE), expected, error);
}

fn identity(db: &str, action: &str) {
    liberty(
        db,
        &[
            "user",
            action,
            "--user",
            USER,
            "--issuer",
            ISSUER,
            "--subject",
            SUBJECT,
        ],
    );
}

async fn link_reader(db: &str, pool: PgPoolOptions, connect: PgConnectOptions) -> Store {
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &USER.parse().unwrap(),
            email: "reader@example.test",
            name: "Reader",
            password_hash: None,
        })
        .await
        .unwrap();
    grant_role(db, "p1", "viewer");
    identity(db, "link-identity");
    store
}

fn grant_role(db: &str, project: &str, role: &str) {
    liberty(
        db,
        &[
            "member",
            "add",
            "--project",
            project,
            "--user",
            USER,
            "--role",
            role,
        ],
    );
}

#[sqlx::test(migrations = false)]
async fn oauth_discovery_rechecks_the_user_link_on_each_request(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1", "p2"]);
    let local = create(&db, "p1", "viewer", "local reader");
    link_reader(&db, pool, connect).await;

    let (keys, sign) = issuer();
    let (listener, addr) = start(&db, &discovery_flags(&keys)).await;
    check_metadata(addr, SCOPE);
    challenge(&list(addr, None), StatusCode::UNAUTHORIZED, None);
    challenge(
        &list(addr, Some(&local)),
        StatusCode::UNAUTHORIZED,
        Some("invalid_token"),
    );
    challenge(
        &list(addr, Some(&sign("profile", None))),
        StatusCode::FORBIDDEN,
        Some("insufficient_scope"),
    );

    let token = sign(SCOPE, None);
    let mut response = list(addr, Some(&token));
    assert_eq!(response.status(), StatusCode::OK);
    let reply: Value =
        serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap();
    let projects = reply["result"]["structuredContent"]["result"]
        .as_array()
        .unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["id"], "p1");
    identity(&db, "unlink-identity");
    challenge(
        &list(addr, Some(&token)),
        StatusCode::UNAUTHORIZED,
        Some("invalid_token"),
    );
    listener.terminate().await;
}
