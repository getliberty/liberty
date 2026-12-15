//! The OAuth resource as a standard MCP client sees it: RFC 9728 metadata,
//! RFC 6750 challenges, RFC 8707 audiences and RFC 9068 access tokens.
//! One listener per resource; the issuer is a local signing key.

use std::{net::SocketAddr, time::Duration};

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use liberty_auth::TestIssuer;
use liberty_store::PrincipalKind;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::NamedTempFile;
use ureq::{
    Body,
    http::{Response, StatusCode, header::WWW_AUTHENTICATE},
};

use super::{
    CONTENT_SCOPE, HOST, ISSUER, METADATA, SCOPE, SUBJECT, USER, check_metadata, issuer_flags,
    link_reader, prepare, url_of,
};
use crate::mcp::http::{post_at, start_at};

const ADMIN_HOST: &str = "admin.example.test";
const ADMIN_SCOPE: &str = "liberty.admin.read";

/// A local issuer whose public key set is in a file, and its signer.
struct Issuer {
    signer: TestIssuer,
    keys: NamedTempFile,
}

impl Issuer {
    fn new() -> Self {
        let signer = TestIssuer::new("integration").unwrap();
        let keys = NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut keys.as_file(), &signer.jwks()).unwrap();
        Self { signer, keys }
    }

    fn sign(&self, claims: &Value) -> String {
        self.signer.sign("at+jwt", claims).unwrap()
    }
}

fn claims(host: &str, scope: &str) -> Value {
    let now = get_current_timestamp();
    json!({"iss":ISSUER,"aud":format!("https://{host}/mcp"),"sub":SUBJECT,"client_id":"test-reader",
        "jti":uuid::Uuid::new_v4().to_string(),"iat":now,"exp":now+300,"scope":scope})
}

fn list_at(addr: SocketAddr, target: &str, host: &str, token: Option<&str>) -> Response<Body> {
    let params = json!({"name":"project_list","arguments":{}});
    post_at(addr, target, host, token, &params)
}

/// The RFC 6750 challenge of one resource. `error` is absent when the
/// request carried no credential the resource supports (RFC 6750 §3.1).
pub(super) fn expect_challenge(
    response: &Response<Body>,
    (host, scope): (&str, &str),
    expected: StatusCode,
    error: Option<&str>,
) {
    assert_eq!(response.status(), expected);
    let value = response.headers()[WWW_AUTHENTICATE].to_str().unwrap();
    assert!(value.starts_with("Bearer "), "{value}");
    let metadata = format!("resource_metadata=\"https://{host}{METADATA}\"");
    assert!(value.contains(&metadata), "{value}");
    assert!(value.contains(&format!("scope=\"{scope}\"")), "{value}");
    match error {
        Some(code) => assert!(value.contains(&format!("error=\"{code}\"")), "{value}"),
        None => assert!(!value.contains("error="), "{value}"),
    }
}

fn get(addr: SocketAddr, path: &str) -> u16 {
    ureq::get(&format!("http://{addr}{path}"))
        .header("Host", HOST)
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .unwrap()
        .status()
        .as_u16()
}

/// Base64url of `{"alg":"none","typ":"at+jwt","kid":"integration"}`.
const UNSIGNED_HEADER: &str = "eyJhbGciOiJub25lIiwidHlwIjoiYXQrand0Iiwia2lkIjoiaW50ZWdyYXRpb24ifQ";

/// The issuer's genuine claims under an `alg: none` header, unsigned.
fn unsigned(issuer: &Issuer, claims: &Value) -> String {
    let genuine = issuer.sign(claims);
    let payload = genuine.split('.').nth(1).unwrap();
    format!("{UNSIGNED_HEADER}.{payload}.")
}

fn hmac_with_public_key(issuer: &Issuer, claims: &Value) -> String {
    let mut header = Header::new(Algorithm::HS256);
    header.typ = Some("at+jwt".into());
    header.kid = Some("integration".into());
    let secret = EncodingKey::from_secret(&issuer.signer.jwks());
    encode(&header, claims, &secret).unwrap()
}

/// Tokens that fail verification for each reason a client can cause.
fn refused_tokens(issuer: &Issuer) -> Vec<(&'static str, String)> {
    let good = claims(HOST, SCOPE);
    let changed = |name: &str, value: Value| {
        let mut data = good.clone();
        data[name] = value;
        issuer.sign(&data)
    };
    let now = get_current_timestamp();
    vec![
        ("alg none", unsigned(issuer, &good)),
        (
            "HS256 keyed with the JWKS",
            hmac_with_public_key(issuer, &good),
        ),
        (
            "unknown key",
            TestIssuer::new("other")
                .unwrap()
                .sign("at+jwt", &good)
                .unwrap(),
        ),
        (
            "wrong issuer",
            changed("iss", json!("https://other.example.test")),
        ),
        ("expired", changed("exp", json!(now))),
        ("not yet valid", changed("nbf", json!(now + 3600))),
        ("issued in the future", changed("iat", json!(now + 3600))),
        (
            "admin audience",
            changed("aud", json!(format!("https://{ADMIN_HOST}/mcp"))),
        ),
        (
            "trailing slash",
            changed("aud", json!(format!("https://{HOST}/mcp/"))),
        ),
        (
            "origin only",
            changed("aud", json!(format!("https://{HOST}"))),
        ),
        (
            "ID token profile",
            issuer.signer.sign("JWT", &good).unwrap(),
        ),
    ]
}

#[sqlx::test(migrations = false)]
async fn oauth_resource_follows_the_mcp_authorization_spec(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    link_reader(&db, pool, connect).await;
    let issuer = Issuer::new();
    let mut flags = vec!["--projects"];
    flags.extend(issuer_flags(&issuer.keys));
    let (listener, addr) = start_at(&db, HOST, &flags).await;
    let resource = (HOST, SCOPE);

    // RFC 9728 §3: path-inserted metadata for `/mcp`, whose `resource` is
    // the challenge's URL minus the well-known segment (§3.3). A root
    // document would describe the origin, which is not this resource.
    check_metadata(addr, SCOPE);
    assert_eq!(get(addr, "/.well-known/oauth-protected-resource"), 404);
    expect_challenge(
        &list_at(addr, "/mcp", HOST, None),
        resource,
        StatusCode::UNAUTHORIZED,
        None,
    );

    for (reason, token) in refused_tokens(&issuer) {
        let response = list_at(addr, "/mcp", HOST, Some(&token));
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{reason}");
        expect_challenge(
            &response,
            resource,
            StatusCode::UNAUTHORIZED,
            Some("invalid_token"),
        );
    }
    let mut skewed = claims(HOST, SCOPE);
    skewed["iat"] = json!(get_current_timestamp() + 20);
    let skewed = issuer.sign(&skewed);
    assert_eq!(
        list_at(addr, "/mcp", HOST, Some(&skewed)).status(),
        StatusCode::OK
    );

    // RFC 6750 §2.3 and MCP: never take a token from the query string.
    let token = issuer.sign(&claims(HOST, SCOPE));
    let query = format!("/mcp?access_token={token}");
    expect_challenge(
        &list_at(addr, &query, HOST, None),
        resource,
        StatusCode::UNAUTHORIZED,
        None,
    );
    let both = list_at(addr, &query, HOST, Some(&token));
    expect_challenge(
        &both,
        resource,
        StatusCode::BAD_REQUEST,
        Some("invalid_request"),
    );
    assert_eq!(
        list_at(addr, "/mcp?x=1", HOST, Some(&token)).status(),
        StatusCode::OK
    );
    listener.terminate().await;
}

#[sqlx::test(migrations = false)]
async fn admin_and_project_resources_never_accept_each_others_tokens(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let store = link_reader(&db, pool, connect).await;
    store
        .access()
        .instance_admins()
        .grant(PrincipalKind::User, USER, "bootstrap")
        .await
        .unwrap();
    let issuer = Issuer::new();
    let with = |scope: &'static str| {
        let mut flags = vec![scope];
        flags.extend(issuer_flags(&issuer.keys));
        flags
    };
    let (project, project_addr) = start_at(&db, HOST, &with("--projects")).await;
    let (admin, admin_addr) = start_at(&db, ADMIN_HOST, &with("--admin")).await;
    let call =
        |(addr, host): (SocketAddr, &str), token: &str| list_at(addr, "/mcp", host, Some(token));
    let at_project = (project_addr, HOST);
    let at_admin = (admin_addr, ADMIN_HOST);

    let project_token = issuer.sign(&claims(HOST, SCOPE));
    let admin_token = issuer.sign(&claims(ADMIN_HOST, ADMIN_SCOPE));
    assert_eq!(call(at_project, &project_token).status(), StatusCode::OK);
    assert_eq!(call(at_admin, &admin_token).status(), StatusCode::OK);
    let invalid = |response, resource| {
        expect_challenge(
            &response,
            resource,
            StatusCode::UNAUTHORIZED,
            Some("invalid_token"),
        );
    };
    invalid(call(at_admin, &project_token), (ADMIN_HOST, ADMIN_SCOPE));
    invalid(call(at_project, &admin_token), (HOST, SCOPE));

    // Every scope cannot widen an audience; the right audience needs its own scope.
    let every = format!("{SCOPE} {ADMIN_SCOPE} {CONTENT_SCOPE}");
    invalid(
        call(at_admin, &issuer.sign(&claims(HOST, &every))),
        (ADMIN_HOST, ADMIN_SCOPE),
    );
    invalid(
        call(at_project, &issuer.sign(&claims(ADMIN_HOST, &every))),
        (HOST, SCOPE),
    );
    let insufficient = call(at_admin, &issuer.sign(&claims(ADMIN_HOST, SCOPE)));
    let resource = (ADMIN_HOST, ADMIN_SCOPE);
    expect_challenge(
        &insufficient,
        resource,
        StatusCode::FORBIDDEN,
        Some("insufficient_scope"),
    );
    let mut grant = claims(ADMIN_HOST, &every);
    grant["liberty_project_id"] = json!("p1");
    invalid(
        call(at_admin, &issuer.sign(&grant)),
        (ADMIN_HOST, ADMIN_SCOPE),
    );
    project.terminate().await;
    admin.terminate().await;
}
