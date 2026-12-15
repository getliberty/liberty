//! End-to-end remote MCP sign-in proof using the local signing issuer fixture:
//! RFC 9728 protected-resource discovery, RFC 6750 bearer challenges, browser
//! consent token issuance for project discovery, selected-project content, and
//! separate admin MCP, cross-audience refusal across all three listeners,
//! non-admin refusal on admin MCP, and immediate revocation of standing and
//! linked external identities.

use std::{net::SocketAddr, time::Duration};

use jsonwebtoken::get_current_timestamp;
use liberty_auth::TestIssuer;
use liberty_store::{NewUser, PrincipalKind, Store};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::NamedTempFile;
use ureq::http::StatusCode;

use super::spec::expect_challenge;
use super::{
    CLIENT, CONTENT_SCOPE, HOST, ISSUER, METADATA, SCOPE, SUBJECT, USER, content_flags,
    discovery_flags, grant_role, identity, issuer_flags, liberty, link_reader, prepare, url_of,
};
use crate::mcp::http::{post, start_at};

const CONTENT_HOST: &str = "content.mcp.example.test";
const ADMIN_HOST: &str = "admin.example.test";
const ADMIN_SCOPE: &str = "liberty.admin.read";
const MEMBER_USER: &str = "u-member";
const MEMBER_SUBJECT: &str = "member-subject";

struct LocalIssuer {
    signer: TestIssuer,
    keys: NamedTempFile,
}

impl LocalIssuer {
    fn new() -> Self {
        let signer = TestIssuer::new("signin-e2e").unwrap();
        let keys = NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut keys.as_file(), &signer.jwks()).unwrap();
        Self { signer, keys }
    }

    fn issue(&self, host: &str, subject: &str, scope: &str, project: Option<&str>) -> String {
        let now = get_current_timestamp();
        let mut claims = json!({
            "iss": ISSUER,
            "aud": format!("https://{host}/mcp"),
            "sub": subject,
            "client_id": CLIENT,
            "jti": uuid::Uuid::new_v4().to_string(),
            "iat": now,
            "exp": now + 300,
            "scope": scope,
        });
        if let Some(project_id) = project {
            claims["liberty_project_id"] = json!(project_id);
        }
        self.signer.sign("at+jwt", &claims).unwrap()
    }
}

fn fetch_metadata(addr: SocketAddr, host: &str) -> Value {
    let mut response = ureq::get(&format!("http://{addr}{METADATA}"))
        .header("Host", host)
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
}

fn call_tool(addr: SocketAddr, host: &str, token: &str, name: &str, arguments: &Value) -> Value {
    let params = json!({"name": name, "arguments": arguments});
    let mut response = post(addr, host, Some(token), &params);
    assert_eq!(response.status(), StatusCode::OK, "{host} {name}");
    serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
}

async fn seed_member(db: &str, store: &Store) {
    store
        .access()
        .users()
        .create(NewUser {
            id: &MEMBER_USER.parse().unwrap(),
            email: "member@example.test",
            name: "Member",
            password_hash: None,
        })
        .await
        .unwrap();
    liberty(
        db,
        &[
            "member",
            "add",
            "--project",
            "p1",
            "--user",
            MEMBER_USER,
            "--role",
            "viewer",
        ],
    );
    liberty(
        db,
        &[
            "user",
            "link-identity",
            "--user",
            MEMBER_USER,
            "--issuer",
            ISSUER,
            "--subject",
            MEMBER_SUBJECT,
        ],
    );
}

#[sqlx::test(migrations = false)]
async fn remote_sign_in_discovery_consent_and_cross_surface_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1", "p2", "p3"]);
    let store = link_reader(&db, pool, connect).await;
    grant_role(&db, "p2", "editor");
    store
        .access()
        .instance_admins()
        .grant(PrincipalKind::User, USER, "bootstrap")
        .await
        .unwrap();
    seed_member(&db, &store).await;

    let issuer = LocalIssuer::new();
    let mut admin_flags = vec!["--admin"];
    admin_flags.extend(issuer_flags(&issuer.keys));
    let (discovery, disc_addr) = start_at(&db, HOST, &discovery_flags(&issuer.keys)).await;
    let (content, content_addr) = start_at(&db, CONTENT_HOST, &content_flags(&issuer.keys)).await;
    let (admin, admin_addr) = start_at(&db, ADMIN_HOST, &admin_flags).await;

    // Step 1: Unauthenticated client receives RFC 6750 challenge and discovers RFC 9728 metadata on all 3 surfaces.
    for (addr, host, scope) in [
        (disc_addr, HOST, SCOPE),
        (content_addr, CONTENT_HOST, CONTENT_SCOPE),
        (admin_addr, ADMIN_HOST, ADMIN_SCOPE),
    ] {
        let challenge = post(
            addr,
            host,
            None,
            &json!({"name": "project_list", "arguments": {}}),
        );
        expect_challenge(&challenge, (host, scope), StatusCode::UNAUTHORIZED, None);
        let metadata = fetch_metadata(addr, host);
        assert_eq!(metadata["resource"], format!("https://{host}/mcp"));
        assert_eq!(metadata["authorization_servers"], json!([ISSUER]));
        assert_eq!(metadata["scopes_supported"], json!([scope]));
    }

    // Step 2: Simulated browser consent at ISSUER -> discovery token lists direct project choices (p1, p2; never p3).
    let disc_token = issuer.issue(HOST, SUBJECT, SCOPE, None);
    let choices = call_tool(disc_addr, HOST, &disc_token, "project_choices", &json!({}));
    let ids: Vec<&str> = choices["result"]["structuredContent"]["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["p1", "p2"], "{choices}");

    // Step 3: Explicit consent for p1 -> content token reads p1 only and is rejected on p2.
    let content_token = issuer.issue(CONTENT_HOST, SUBJECT, CONTENT_SCOPE, Some("p1"));
    let ok_query = call_tool(
        content_addr,
        CONTENT_HOST,
        &content_token,
        "groq_query",
        &json!({"project": "p1", "dataset": "d1", "query": "1 + 1"}),
    );
    assert_eq!(ok_query["result"]["structuredContent"]["result"], json!(2));
    let other_proj = call_tool(
        content_addr,
        CONTENT_HOST,
        &content_token,
        "groq_query",
        &json!({"project": "p2", "dataset": "d1", "query": "1 + 1"}),
    );
    assert_eq!(other_proj["result"]["isError"], true, "{other_proj}");

    // Step 4: Separate admin consent -> instance admin succeeds on admin MCP; non-admin with valid admin JWT is refused.
    let admin_token = issuer.issue(ADMIN_HOST, SUBJECT, ADMIN_SCOPE, None);
    let audit = call_tool(
        admin_addr,
        ADMIN_HOST,
        &admin_token,
        "audit_list",
        &json!({"limit": 1}),
    );
    assert_eq!(
        audit["result"]["structuredContent"]["outcome"], "applied",
        "{audit}"
    );
    let member_admin_token = issuer.issue(ADMIN_HOST, MEMBER_SUBJECT, ADMIN_SCOPE, None);
    let member_refused = post(
        admin_addr,
        ADMIN_HOST,
        Some(&member_admin_token),
        &json!({"name": "audit_list", "arguments": {"limit": 1}}),
    );
    assert_eq!(member_refused.status(), StatusCode::UNAUTHORIZED);

    // Step 5: Cross-audience tokens are rejected across every surface pair.
    for (addr, host, wrong_token) in [
        (admin_addr, ADMIN_HOST, &disc_token),
        (admin_addr, ADMIN_HOST, &content_token),
        (disc_addr, HOST, &admin_token),
        (disc_addr, HOST, &content_token),
        (content_addr, CONTENT_HOST, &disc_token),
        (content_addr, CONTENT_HOST, &admin_token),
    ] {
        let resp = post(
            addr,
            host,
            Some(wrong_token),
            &json!({"name": "project_list", "arguments": {}}),
        );
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{host}");
    }

    // Step 6: Revoking instance_admins standing stops admin JWT immediately while content keeps working.
    assert!(
        store
            .access()
            .instance_admins()
            .revoke(PrincipalKind::User, USER)
            .await
            .unwrap()
    );
    let revoked_admin = post(
        admin_addr,
        ADMIN_HOST,
        Some(&admin_token),
        &json!({"name": "audit_list", "arguments": {"limit": 1}}),
    );
    assert_eq!(revoked_admin.status(), StatusCode::UNAUTHORIZED);
    let still_ok = call_tool(
        content_addr,
        CONTENT_HOST,
        &content_token,
        "groq_query",
        &json!({"project": "p1", "dataset": "d1", "query": "1 + 1"}),
    );
    assert_eq!(still_ok["result"]["structuredContent"]["result"], json!(2));

    // Step 7: Unlinking external identity stops discovery and content JWTs immediately.
    identity(&db, "unlink-identity");
    for (addr, host, token) in [
        (disc_addr, HOST, &disc_token),
        (content_addr, CONTENT_HOST, &content_token),
    ] {
        let resp = post(
            addr,
            host,
            Some(token),
            &json!({"name": "project_get", "arguments": {"project": "p1"}}),
        );
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{host}");
    }

    discovery.terminate().await;
    content.terminate().await;
    admin.terminate().await;
}
