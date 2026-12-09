//! Browser sign-in accepts a nonce-bound identity from the configured issuer only.

use jsonwebtoken::get_current_timestamp;
use liberty_store::ExternalIdentity;
use serde_json::{Value, json};

use super::{ISSUER, Issuer, claims, verifier};
use crate::oauth::IdTokenVerifier;

pub(super) const CLIENT: &str = "studio-client";
const NONCE: &str = "one-browser-attempt";

fn policy(issuer: &Issuer) -> IdTokenVerifier {
    let keys = issuer.jwks();
    IdTokenVerifier::new(ISSUER.into(), CLIENT.into(), &keys).unwrap()
}

pub(super) fn identity() -> Value {
    let now = get_current_timestamp();
    json!({"iss":ISSUER,"aud":CLIENT,"sub":"alice","nonce":NONCE,"exp":now+300,"iat":now})
}

#[test]
fn uses_the_exact_issuer_and_subject_and_ignores_email() {
    let issuer = Issuer::new("signing").unwrap();
    let policy = policy(&issuer);
    let mut body = identity();
    body["email"] = json!("different@example.test");
    for azp in [None, Some(CLIENT)] {
        if let Some(client) = azp {
            body["azp"] = json!(client);
        }
        let signed = issuer.sign("JWT", &body).unwrap();
        let actual = policy.verify(&signed, NONCE).unwrap();
        assert!(actual.identity() == &ExternalIdentity::new(ISSUER, "alice").unwrap());
        assert!(policy.verify(&signed, "other-attempt").is_err());
    }
}

#[test]
fn requires_unambiguous_identity_claims_and_a_valid_signature() {
    let issuer = Issuer::new("signing").unwrap();
    let policy = policy(&issuer);
    let now = get_current_timestamp();
    for (field, invalid) in [
        ("iss", json!("https://other.example")),
        ("iss", json!([ISSUER])),
        ("aud", json!("another-client")),
        ("aud", json!([CLIENT, "other"])),
        ("sub", json!("")),
        ("exp", json!(now - 1)),
        ("iat", json!(now + 3600)),
        ("nbf", json!("tomorrow")),
        ("azp", json!("other-client")),
        ("azp", Value::Null),
        ("nonce", Value::Null),
    ] {
        let mut body = identity();
        body[field] = invalid;
        assert!(
            policy
                .verify(&issuer.sign("JWT", &body).unwrap(), NONCE)
                .is_err(),
            "{field}"
        );
    }
    let different = Issuer::new("signing").unwrap();
    assert!(
        policy
            .verify(&different.sign("JWT", &identity()).unwrap(), NONCE)
            .is_err()
    );
    let mut body = identity();
    body["nonce"] = json!("");
    assert!(
        policy
            .verify(&issuer.sign("JWT", &body).unwrap(), "")
            .is_err()
    );
}

#[test]
fn access_and_identity_tokens_are_never_interchangeable() {
    let issuer = Issuer::new("signing").unwrap();
    let policy = policy(&issuer);
    let access = verifier(&json!([issuer.jwk])).unwrap();
    let mut body = claims();
    body["nonce"] = json!(NONCE);
    assert!(access.verify(&issuer.sign("JWT", &body).unwrap()).is_err());
    body["aud"] = json!(CLIENT);
    assert!(
        policy
            .verify(&issuer.sign("at+jwt", &body).unwrap(), NONCE)
            .is_err()
    );
}
