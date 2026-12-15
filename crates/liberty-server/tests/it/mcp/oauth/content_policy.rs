//! End-to-end remote OAuth Content MCP policy & consent semantics:
//! - `project_choices` names each project's live `contentMcpPolicy`.
//! - Issued project grant records `liberty_content_policy` (fail-closed to
//!   `read` when absent).
//! - Effective ceiling = `min(project_current_level, grant_consented_level)`:
//!   lowering takes effect on the next call; raising never widens an existing
//!   grant until new consent.
//! - Ceiling-never-a-grant, 2026-07-28 round-trip elicitation, admin isolation.
//!
//! Human review: auth, consent, destructive confirmation.

use std::net::SocketAddr;
use std::time::Duration;

use jsonwebtoken::get_current_timestamp;
use liberty_auth::TestIssuer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::NamedTempFile;
use ureq::http::StatusCode;

use super::{
    CLIENT, CONTENT_SCOPE, HOST, ISSUER, SCOPE, SUBJECT, content_flags, discovery_flags,
    grant_role, link_reader, prepare, start, tool, url_of,
};
use crate::mcp::http::start_at;
use crate::mcp::policy_support::{
    ADMIN_TOOLS, assert_applied, assert_forbidden, draft_create_args, set_policy,
};

const STATELESS: &str = "2026-07-28";
const DISCOVERY_HOST: &str = "discover.mcp.example.test";

struct Signer {
    issuer: TestIssuer,
    keys: NamedTempFile,
}

impl Signer {
    fn new() -> Self {
        let issuer = TestIssuer::new("content-policy").unwrap();
        let keys = NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut keys.as_file(), &issuer.jwks()).unwrap();
        Self { issuer, keys }
    }

    fn token(
        &self,
        host: &str,
        scope: &str,
        project: Option<&str>,
        policy: Option<&str>,
    ) -> String {
        let now = get_current_timestamp();
        let mut claims = json!({
            "iss": ISSUER,
            "aud": format!("https://{host}/mcp"),
            "sub": SUBJECT,
            "client_id": CLIENT,
            "jti": uuid::Uuid::new_v4().to_string(),
            "iat": now,
            "exp": now + 300,
            "scope": scope,
        });
        if let Some(id) = project {
            claims["liberty_project_id"] = json!(id);
        }
        if let Some(level) = policy {
            claims["liberty_content_policy"] = json!(level);
        }
        self.issuer.sign("at+jwt", &claims).unwrap()
    }
}

fn post_stateless(
    addr: SocketAddr,
    token: &str,
    name: &str,
    arguments: &Value,
    extra: Value,
) -> Value {
    let mut params = json!({
        "name": name,
        "arguments": arguments,
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": STATELESS,
            "io.modelcontextprotocol/clientInfo": {"name": "remote-test", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {"elicitation": {"form": {}}},
        },
    });
    if let (Value::Object(params), Value::Object(extra)) = (&mut params, extra) {
        params.extend(extra);
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    let mut response = ureq::post(&format!("http://{addr}/mcp"))
        .header("Host", HOST)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", STATELESS)
        .header("mcp-method", "tools/call")
        .header("mcp-name", name)
        .header("Authorization", &format!("Bearer {token}"))
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .send(body.to_string())
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
}

#[sqlx::test(migrations = false)]
async fn remote_oauth_consent_lowering_raising_roundtrip_elicitation_and_admin_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1", "p2"]);
    let _store = link_reader(&db, pool, connect).await;
    grant_role(&db, "p1", "editor");
    grant_role(&db, "p2", "viewer");
    set_policy(&db, "p1", "drafts");
    set_policy(&db, "p2", "publish");

    let signer = Signer::new();
    let (disc_listener, disc_addr) =
        start_at(&db, DISCOVERY_HOST, &discovery_flags(&signer.keys)).await;
    let (content_listener, addr) = start(&db, &content_flags(&signer.keys)).await;

    // 1. Consent picker (`project_choices`) reports live `contentMcpPolicy`.
    let disc_token = signer.token(DISCOVERY_HOST, SCOPE, None, None);
    let mut resp = crate::mcp::http::post(
        disc_addr,
        DISCOVERY_HOST,
        Some(&disc_token),
        &json!({"name": "project_choices", "arguments": {}}),
    );
    assert_eq!(resp.status(), StatusCode::OK);
    let choices: Value = serde_json::from_str(&resp.body_mut().read_to_string().unwrap()).unwrap();
    let rows = choices["result"]["structuredContent"]["result"]
        .as_array()
        .unwrap();
    assert_eq!(
        (rows[0]["id"].as_str(), rows[0]["contentMcpPolicy"].as_str()),
        (Some("p1"), Some("drafts"))
    );
    assert_eq!(
        (rows[1]["id"].as_str(), rows[1]["contentMcpPolicy"].as_str()),
        (Some("p2"), Some("publish"))
    );

    // 2. Omitted `liberty_content_policy` defaults fail-closed to `read`.
    let read_only = signer.token(HOST, CONTENT_SCOPE, Some("p1"), None);
    assert_forbidden(
        &tool(
            addr,
            &read_only,
            "document_create",
            &draft_create_args("p1", "r1", "no"),
        ),
        "omitted claim fails closed to read",
    );

    // 3. `drafts` grant creates drafts, refuses publish.
    let drafts_grant = signer.token(HOST, CONTENT_SCOPE, Some("p1"), Some("drafts"));
    assert_applied(
        &tool(
            addr,
            &drafts_grant,
            "document_create",
            &draft_create_args("p1", "doc1", "hello"),
        ),
        "draft create",
    );
    let pub_args =
        json!({"project": "p1", "dataset": "d1", "publishedId": "doc1", "draftId": "drafts.doc1"});
    assert_forbidden(
        &tool(addr, &drafts_grant, "document_publish", &pub_args),
        "publish refused at drafts",
    );

    // 4. RAISING project policy `drafts` -> `publish` does NOT widen existing `drafts_grant`.
    set_policy(&db, "p1", "publish");
    assert_forbidden(
        &tool(addr, &drafts_grant, "document_publish", &pub_args),
        "raising project policy keeps existing drafts grant capped",
    );

    // 5. NEW consent at `publish` unlocks publish + 2026-07-28 round-trip destructive delete.
    let publish_grant = signer.token(HOST, CONTENT_SCOPE, Some("p1"), Some("publish"));
    assert_applied(
        &tool(addr, &publish_grant, "document_publish", &pub_args),
        "publish",
    );

    let delete_args = json!({"project": "p1", "dataset": "d1", "publishedId": "doc1"});
    let first = post_stateless(
        addr,
        &publish_grant,
        "document_delete",
        &delete_args,
        json!({}),
    );
    let state = first["result"]["requestState"]
        .as_str()
        .unwrap_or_else(|| panic!("expected requestState, got {first}"))
        .to_owned();
    let confirmed = post_stateless(
        addr,
        &publish_grant,
        "document_delete",
        &delete_args,
        json!({
            "requestState": state,
            "inputResponses": {"confirm": {"action": "accept", "content": {"confirm": "doc1"}}},
        }),
    );
    assert_applied(&confirmed, "round-trip document_delete");

    // 6. LOWERING project policy `publish` -> `drafts` -> `read` takes effect on the very next call.
    set_policy(&db, "p1", "drafts");
    assert_forbidden(
        &tool(
            addr,
            &publish_grant,
            "document_publish",
            &json!({"project": "p1", "dataset": "d1", "publishedId": "doc2", "draftId": "drafts.doc2"}),
        ),
        "lowering publish -> drafts immediate",
    );
    assert_applied(
        &tool(
            addr,
            &publish_grant,
            "document_create",
            &draft_create_args("p1", "doc2", "ok"),
        ),
        "draft create still ok after lowering to drafts",
    );
    set_policy(&db, "p1", "read");
    assert_forbidden(
        &tool(
            addr,
            &publish_grant,
            "document_create",
            &draft_create_args("p1", "doc3", "no"),
        ),
        "lowering drafts -> read immediate",
    );

    // 7. Ceiling-never-a-grant: Viewer on `p2` (`publish` policy + `publish` grant) stays blocked.
    let p2_viewer = signer.token(HOST, CONTENT_SCOPE, Some("p2"), Some("publish"));
    assert_forbidden(
        &tool(
            addr,
            &p2_viewer,
            "document_create",
            &draft_create_args("p2", "v1", "denied"),
        ),
        "viewer on publish project",
    );

    // 8. Admin tools strictly refused on remote project grants at every policy level.
    for policy in ["read", "drafts", "publish"] {
        set_policy(&db, "p1", policy);
        for admin_tool in ADMIN_TOOLS {
            let refused = tool(addr, &publish_grant, admin_tool, &json!({"project": "p1"}));
            assert!(
                refused["error"].is_object(),
                "{admin_tool} at {policy}: {refused}"
            );
        }
    }

    disc_listener.terminate().await;
    content_listener.terminate().await;
}
