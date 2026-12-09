//! Key rotation without a restart: a whole key set replaces the last one,
//! and a set that fails the startup checks leaves the last one in force.

use serde_json::{Value, json};

use super::{Issuer, claims, verifier};
use crate::oauth::{KeySetError, TokenDenied};

fn set(keys: &[&Value]) -> Vec<u8> {
    serde_json::to_vec(&json!({ "keys": keys })).unwrap()
}

#[test]
fn a_reload_swaps_the_whole_key_set_and_keeps_it_on_error() {
    let old = Issuer::new("old").unwrap();
    let new = Issuer::new("new").unwrap();
    let auth = verifier(&json!([old.jwk])).unwrap();
    let accepts = |issuer: &Issuer| auth.verify(&issuer.sign("at+jwt", &claims()).unwrap());
    assert_eq!(accepts(&new).err(), Some(TokenDenied::InvalidToken));

    assert_eq!(auth.reload(&set(&[&old.jwk, &new.jwk])).unwrap(), 2);
    assert!(accepts(&old).is_ok() && accepts(&new).is_ok());

    assert_eq!(auth.reload(&set(&[&new.jwk])).unwrap(), 1);
    assert_eq!(accepts(&old).err(), Some(TokenDenied::InvalidToken));
    assert!(accepts(&new).is_ok());

    let mut private = new.jwk.clone();
    private["d"] = json!("private-component");
    for (bad, expected) in [
        (set(&[]), "Empty"),
        (b"{".to_vec(), "Malformed"),
        (set(&[&new.jwk, &new.jwk]), "Duplicate"),
        (set(&[&old.jwk, &private]), "Malformed"),
    ] {
        let error: KeySetError = auth.reload(&bad).unwrap_err();
        assert_eq!(format!("{error:?}"), expected);
        assert!(accepts(&new).is_ok(), "{expected}: the last good set stays");
        assert!(
            accepts(&old).is_err(),
            "{expected}: nothing partial is kept"
        );
    }
}
