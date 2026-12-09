//! Pinned JWT verification. Human review required for profile and key selection.

use std::collections::HashMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, de::DeserializeOwned};

use super::{TokenDenied, fields::unsupported, keys::Key};

// jsonwebtoken 9 ignores critical extensions. Inspect the protected header for
// unsupported semantics while selecting the key. Its decoder checks the alg.
#[derive(Deserialize)]
struct Header {
    typ: String,
    kid: String,
    #[serde(
        default,
        rename = "crit",
        alias = "b64",
        deserialize_with = "unsupported"
    )]
    _extension: (),
}

#[derive(Clone, Copy)]
pub(super) enum Profile {
    Access,
    Identity,
}

impl Profile {
    fn accepts(self, typ: &str) -> bool {
        match self {
            Self::Access => {
                typ.eq_ignore_ascii_case("at+jwt") || typ.eq_ignore_ascii_case("application/at+jwt")
            }
            Self::Identity => typ.eq_ignore_ascii_case("JWT"),
        }
    }
}

pub(super) fn decode<T: DeserializeOwned>(
    profile: Profile,
    token: &str,
    keys: &HashMap<String, Key>,
) -> Result<T, TokenDenied> {
    let (encoded, _) = token.split_once('.').ok_or(TokenDenied::InvalidToken)?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded)?;
    let header: Header = serde_json::from_slice(&bytes)?;
    if !profile.accepts(&header.typ) {
        return Err(TokenDenied::InvalidToken);
    }
    let key = keys.get(&header.kid).ok_or(TokenDenied::InvalidToken)?;
    Ok(jsonwebtoken::decode::<T>(token, &key.decoding, &key.validation)?.claims)
}
