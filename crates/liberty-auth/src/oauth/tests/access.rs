//! Access tokens against the MCP authorization profile: RFC 9068 audience and
//! time claims, and JOSE algorithm confusion (RFC 8725 §2.1, §3.1).

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use serde_json::{Value, json};

use super::{Issuer, RESOURCE, claims, verifier};
use crate::oauth::TokenDenied;
use crate::oauth::lifetime::CLOCK_SKEW_SECONDS;

fn segment(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).unwrap())
}

#[test]
fn unsigned_and_symmetric_tokens_never_verify_against_a_public_key() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let payload = segment(&claims());
    for alg in ["none", "None", "NONE"] {
        let header = segment(&json!({"alg":alg,"typ":"at+jwt","kid":"one"}));
        for signature in ["", "AA"] {
            let token = format!("{header}.{payload}.{signature}");
            assert_eq!(auth.verify(&token).err(), Some(TokenDenied::InvalidToken));
        }
    }
    // The classic confusion: an HMAC keyed with the published public key.
    let public = [
        serde_json::to_vec(&issuer.jwk).unwrap(),
        issuer.jwks(),
        issuer.jwk["x"].as_str().unwrap().as_bytes().to_vec(),
    ];
    for secret in public {
        for alg in [Algorithm::HS256, Algorithm::HS384, Algorithm::HS512] {
            let mut header = Header::new(alg);
            header.typ = Some("at+jwt".into());
            header.kid = Some("one".into());
            let token = encode(&header, &claims(), &EncodingKey::from_secret(&secret)).unwrap();
            assert_eq!(auth.verify(&token).err(), Some(TokenDenied::InvalidToken));
        }
    }
}

#[test]
fn the_header_cannot_choose_another_algorithm_for_a_configured_key() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let genuine = issuer.sign("at+jwt", &claims()).unwrap();
    let (_, rest) = genuine.split_once('.').unwrap();
    for alg in ["RS256", "PS256", "ES384", "EdDSA"] {
        let header = segment(&json!({"alg":alg,"typ":"at+jwt","kid":"one"}));
        let token = format!("{header}.{rest}");
        assert_eq!(auth.verify(&token).err(), Some(TokenDenied::InvalidToken));
    }
    // A key ID naming another configured key does not verify this signature.
    let other = Issuer::new("two").unwrap();
    let both = verifier(&json!([issuer.jwk, other.jwk])).unwrap();
    let header = segment(&json!({"alg":"ES256","typ":"at+jwt","kid":"two"}));
    let token = format!("{header}.{rest}");
    assert_eq!(both.verify(&token).err(), Some(TokenDenied::InvalidToken));
    let header = segment(&json!({"alg":"ES256","typ":"at+jwt"}));
    let token = format!("{header}.{rest}");
    assert_eq!(both.verify(&token).err(), Some(TokenDenied::InvalidToken));
}

#[test]
fn audience_must_name_this_exact_resource() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let with = |aud: Value| {
        let mut data = claims();
        data["aud"] = aud;
        auth.verify(&issuer.sign("at+jwt", &data).unwrap())
    };
    // RFC 9068 §4: the audience contains this resource's identifier. Some
    // issuers add their own userinfo audience next to the requested one.
    assert!(with(json!([RESOURCE, "https://issuer.example/userinfo"])).is_ok());
    for other in [
        json!("https://mcp.example/mcp/"),
        json!("http://mcp.example/mcp"),
        json!("https://mcp.example"),
        json!("https://mcp.example/"),
        json!("https://mcp.example:8443/mcp"),
        json!("https://MCP.example/mcp"),
        json!("https://admin.example/mcp"),
        json!("mcp.example/mcp"),
        json!(["https://admin.example/mcp"]),
        json!([]),
        json!(null),
    ] {
        assert_eq!(
            with(other.clone()).err(),
            Some(TokenDenied::InvalidToken),
            "{other}"
        );
    }
}

#[test]
fn issuer_clock_skew_is_tolerated_but_expiry_is_exact() {
    let issuer = Issuer::new("one").unwrap();
    let auth = verifier(&json!([issuer.jwk])).unwrap();
    let now = get_current_timestamp();
    let with = |name: &str, value: u64| {
        let mut data = claims();
        data[name] = json!(value);
        auth.verify(&issuer.sign("at+jwt", &data).unwrap())
    };
    // Leave a margin for the seconds the test itself takes.
    for name in ["iat", "nbf"] {
        assert!(with(name, now + CLOCK_SKEW_SECONDS / 2).is_ok(), "{name}");
        let late = now + CLOCK_SKEW_SECONDS + 30;
        assert_eq!(with(name, late).err(), Some(TokenDenied::InvalidToken));
    }
    for expired in [now, now - 1, now - CLOCK_SKEW_SECONDS / 2] {
        assert_eq!(with("exp", expired).err(), Some(TokenDenied::InvalidToken));
    }
}
