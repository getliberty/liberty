//! An ephemeral local issuer. No provider, network or committed test keys.
//! - `identity`: browser sign-in claims and profile isolation.
//! - `browser`: browser exchange and callback binding.
//! - `access`: audience, time claims and algorithm confusion (MCP authorization).
//! - `reload`: replacing the key set without a restart.

use super::TestIssuer as Issuer;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, get_current_timestamp};
use serde_json::{Value, json};

use super::{AccessTokenVerifier, KeySetError, TokenDenied};
use liberty_core::ContentMcpPolicy;
use liberty_store::ExternalIdentity;

const ISSUER: &str = "https://issuer.example";
const RESOURCE: &str = "https://mcp.example/mcp";
const SCOPE: &str = "read";

fn claims() -> Value {
    let now = get_current_timestamp();
    json!({"iss":ISSUER,"aud":RESOURCE,"exp":now+300,"iat":now,"sub":"alice","client_id":"test",
           "jti":"example","scope":"edit read"})
}

fn verifier(keys: &Value) -> Result<AccessTokenVerifier, KeySetError> {
    AccessTokenVerifier::new(
        ISSUER.into(),
        RESOURCE,
        SCOPE,
        &serde_json::to_vec(&json!({"keys":keys})).unwrap(),
    )
}

#[test]
fn accepts_overlapping_rotation_keys_and_only_the_trusted_signature() {
    let first = Issuer::new("first").unwrap();
    let next = Issuer::new("next").unwrap();
    let auth = verifier(&json!([first.jwk, next.jwk])).unwrap();
    for issuer in [&first, &next] {
        let actual = auth
            .verify(&issuer.sign("at+jwt", &claims()).unwrap())
            .unwrap();
        let (actual, project) = actual.into_parts();
        assert!(project.is_none());
        assert!(actual == ExternalIdentity::new(ISSUER, "alice").unwrap());
    }
    for other in [Issuer::new("first").unwrap(), Issuer::new("other").unwrap()] {
        assert!(
            auth.verify(&other.sign("at+jwt", &claims()).unwrap())
                .is_err()
        );
    }
    assert!(auth.verify(&first.sign("JWT", &claims()).unwrap()).is_err());
    assert!(auth.verify("not a token").is_err());
}

#[test]
fn requires_access_token_claims_for_this_resource_and_scope() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let later = get_current_timestamp() + 600;
    for (name, value) in [
        ("iss", json!("https://other.example")),
        ("iss", json!([ISSUER])),
        ("aud", json!("https://mcp.example/admin")),
        ("nbf", json!("later")),
        ("nbf", Value::Null),
        ("cnf", Value::Null),
        ("scope", json!("read  edit")),
        ("scope", Value::Null),
        ("iat", json!(later)),
        ("nbf", json!(later)),
        ("exp", json!(1)),
        ("exp", json!(later.to_string())),
        ("cnf", json!({})),
        ("client_id", json!("")),
        ("sub", json!("")),
        ("jti", json!("")),
    ] {
        let mut data = claims();
        data[name] = value;
        assert!(
            matches!(
                auth.verify(&issuer.sign("at+jwt", &data).unwrap()),
                Err(TokenDenied::InvalidToken)
            ),
            "{name}"
        );
    }
    for name in claims().as_object().unwrap().keys() {
        let mut data = claims();
        data.as_object_mut().unwrap().remove(name).unwrap();
        let error = if name == "scope" {
            TokenDenied::InsufficientScope
        } else {
            TokenDenied::InvalidToken
        };
        assert_eq!(
            auth.verify(&issuer.sign("at+jwt", &data).unwrap()).err(),
            Some(error),
            "{name}"
        );
    }
}

#[test]
fn refuses_ambiguous_or_inappropriate_keys_at_configuration_time() {
    let mut key = Issuer::new("one").unwrap().jwk;
    assert!(matches!(verifier(&json!([])), Err(KeySetError::Empty)));
    assert!(matches!(
        verifier(&json!([key, key])),
        Err(KeySetError::Duplicate)
    ));
    key["use"] = json!("enc");
    assert!(matches!(
        verifier(&json!([key])),
        Err(KeySetError::Unsupported)
    ));
}

#[test]
fn rejects_private_fields_and_malformed_public_coordinates() {
    for name in ["d", "x", "y", "k"] {
        let mut key = Issuer::new("one").unwrap().jwk;
        key[name] = json!("sensitive-field");
        assert!(verifier(&json!([key])).is_err(), "{name}");
    }
}

#[test]
fn rejects_unsupported_critical_headers_even_when_signed() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims()).unwrap());
    for (field, value) in [
        ("crit", json!(["extension"])),
        ("crit", Value::Null),
        ("b64", json!(false)),
    ] {
        let header = json!({"kid":"one", "typ":"at+jwt", "alg":"ES256", field:value});
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap());
        let signed = format!("{encoded}.{payload}");
        let signature =
            jsonwebtoken::crypto::sign(signed.as_bytes(), &issuer.key, Algorithm::ES256).unwrap();
        assert!(matches!(
            auth.verify(&format!("{signed}.{signature}")),
            Err(TokenDenied::InvalidToken)
        ));
    }
}

#[test]
fn only_valid_tokens_can_be_denied_for_insufficient_scope() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let mut data = claims();
    data["scope"] = json!("read_all READ");
    assert!(matches!(
        auth.verify(&issuer.sign("at+jwt", &data).unwrap()),
        Err(TokenDenied::InsufficientScope)
    ));
    data["sub"] = json!(" ");
    assert!(matches!(
        auth.verify(&issuer.sign("at+jwt", &data).unwrap()),
        Err(TokenDenied::InvalidToken)
    ));
}

#[test]
fn key_errors_remain_redacted_and_configuration_is_exact() {
    let mut key = Issuer::new("one").unwrap().jwk;
    let bytes = serde_json::to_vec(&json!({"keys":[key]})).unwrap();
    for (issuer, scope) in [
        ("http://id.example", SCOPE),
        (ISSUER, "read write"),
        (ISSUER, ""),
    ] {
        assert!(matches!(
            AccessTokenVerifier::new(issuer.into(), RESOURCE, scope, &bytes),
            Err(KeySetError::Policy)
        ));
    }
    key["alg"] = json!("sensitive-field");
    let Err(error) = verifier(&json!([key])) else {
        panic!("unexpected key acceptance")
    };
    assert!(!format!("{error:?} {error}").contains("sensitive-field"));
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn rsa_keys_must_meet_the_algorithm_and_provider_limits() {
    for (size, exponent) in [(255, "AQAB"), (1025, "AQAB"), (256, "Ag"), (256, "AAEAAQ")] {
        let n = URL_SAFE_NO_PAD.encode(vec![0xff; size]);
        let key = json!({"kid":"one", "kty":"RSA","alg":"RS256","n":n,"e":exponent});
        assert!(matches!(verifier(&json!([key])), Err(KeySetError::Invalid)));
    }
}

#[test]
fn signed_project_grants_are_never_discovery_credentials() {
    let signer = Issuer::new("one").unwrap();
    let discovery = verifier(&json!([signer.jwk])).unwrap();
    let mut scoped = claims();
    scoped["liberty_project_id"] = json!("p1");
    assert!(matches!(
        discovery.verify(&signer.sign("at+jwt", &scoped).unwrap()),
        Err(TokenDenied::InvalidToken)
    ));
}

#[test]
fn project_verification_requires_a_single_selection_and_the_configured_client() {
    let signer = Issuer::new("one").unwrap();
    let policy = || verifier(&json!([signer.jwk])).unwrap();
    assert!(matches!(
        policy().for_project_client(" ".into()),
        Err(KeySetError::Policy)
    ));
    let auth = policy().for_project_client("test".into()).unwrap();
    let mut scoped = claims();
    let rejected = |value: &Value| {
        assert!(matches!(
            auth.verify(&signer.sign("at+jwt", value).unwrap()),
            Err(TokenDenied::InvalidToken)
        ));
    };
    rejected(&scoped);
    for value in [
        json!(null),
        json!(""),
        json!("bad project"),
        json!(["p1", "p2"]),
    ] {
        scoped["liberty_project_id"] = value;
        rejected(&scoped);
    }
    scoped["liberty_project_id"] = json!("p1");
    let verified = auth
        .verify(&signer.sign("at+jwt", &scoped).unwrap())
        .unwrap();
    // Absent `liberty_content_policy` defaults fail-closed to `read`.
    assert_eq!(verified.content_policy(), Some(ContentMcpPolicy::Read));
    let (_, project) = verified.into_parts();
    assert_eq!(project.unwrap().as_str(), "p1");

    for (raw, expected) in [
        ("read", ContentMcpPolicy::Read),
        ("drafts", ContentMcpPolicy::Drafts),
        ("publish", ContentMcpPolicy::Publish),
    ] {
        scoped["liberty_content_policy"] = json!(raw);
        let verified = auth
            .verify(&signer.sign("at+jwt", &scoped).unwrap())
            .unwrap();
        assert_eq!(verified.content_policy(), Some(expected), "{raw}");
    }
    for bad in [
        json!(null),
        json!(""),
        json!("admin"),
        json!("Publish"),
        json!(["drafts"]),
        json!(1),
    ] {
        scoped["liberty_content_policy"] = bad;
        rejected(&scoped);
    }
    scoped["liberty_content_policy"] = json!("drafts");
    // Discovery (non-project) listeners reject tokens carrying `liberty_content_policy`.
    let discovery = verifier(&json!([signer.jwk])).unwrap();
    let mut discovery_claims = claims();
    discovery_claims["liberty_content_policy"] = json!("drafts");
    assert!(matches!(
        discovery.verify(&signer.sign("at+jwt", &discovery_claims).unwrap()),
        Err(TokenDenied::InvalidToken)
    ));

    scoped["client_id"] = json!("other");
    rejected(&scoped);
}
mod access;
mod browser;
mod identity;
mod reload;
