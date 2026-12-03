//! URL parameters and SSE message data of `GET /v{v}/data/live/events/{dataset}`
//! (`tag`, `includeDrafts=true`, `waitFor=function`;
//! `@sanity/client` `src/data/live.ts`). Unknown names are refused, as on
//! listen.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, choice, flag, parse_known};

/// JSON data of a Live Content `message`. Its id is carried by SSE.
#[derive(Debug, Serialize)]
pub struct LiveMessage<'a> {
    /// Query tags affected by the visible change.
    pub tags: &'a [&'a str],
}

/// Codec for an opaque SSE id bound to the stream's dataset and perspective.
/// The position is a replay hint only. The caller must authorize every read.
pub struct LiveCursor(String);

impl LiveCursor {
    /// The tag identifies a single dataset and draft policy.
    pub fn new(tag: &str) -> Self {
        Self(format!("v1.{}.", URL_SAFE_NO_PAD.encode(tag)))
    }

    /// Encode a listener position without exposing its syntax to clients.
    pub fn encode(&self, position: &[u8]) -> String {
        let mut id = String::with_capacity(self.0.len() + position.len().div_ceil(3) * 4);
        id.push_str(&self.0);
        URL_SAFE_NO_PAD.encode_string(position, &mut id);
        id
    }

    /// A foreign or unreadable event id cannot resume. Send a restart.
    pub fn decode(&self, raw: &[u8]) -> Option<String> {
        let encoded = raw.strip_prefix(self.0.as_bytes())?;
        let Ok(bytes) = URL_SAFE_NO_PAD.decode(encoded) else {
            return None;
        };
        let Ok(position) = String::from_utf8(bytes) else {
            return None;
        };
        Some(position)
    }
}

/// The parsed URL parameters of a live events request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveParams {
    /// `includeDrafts`: also draft sync tags (needs credentials).
    pub include_drafts: bool,
    /// `tag`: the request tag.
    pub tag: Option<String>,
}

/// The values `waitFor` accepts.
const WAIT_FOR: &[&str] = &["function"];

impl LiveParams {
    /// Parses the URL query string's `(name, value)` pairs; value errors
    /// first, in order, then every unknown name at once.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        parse_known(pairs, |parsed: &mut Self, name, value| {
            match name {
                "includeDrafts" => {
                    parsed.include_drafts = flag("includeDrafts", value, Bare::NotBoolean)?;
                }
                "tag" => parsed.tag = Some(value.to_owned()),
                "waitFor" => {
                    choice("waitFor", value, WAIT_FOR)?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_message_matches_client_and_positions_are_stream_local() {
        let message = LiveMessage { tags: &["s1:abc"] };
        assert_eq!(
            serde_json::to_string(&message).unwrap(),
            r#"{"tags":["s1:abc"]}"#
        );
        let cursor = LiveCursor::new("s1:abc");
        let id = cursor.encode(b"txn#doc");
        assert_eq!(cursor.decode(id.as_bytes()).as_deref(), Some("txn#doc"));
        assert_eq!(LiveCursor::new("s1:def").decode(id.as_bytes()), None);
        assert_eq!(cursor.decode(b"?"), None);
    }

    fn parse(list: &[(&str, &str)]) -> Result<LiveParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        LiveParams::parse(&pairs)
    }

    #[test]
    fn parses_the_client_parameters() {
        assert_eq!(
            parse(&[
                ("includeDrafts", "true"),
                ("tag", "t"),
                ("waitFor", "function")
            ]),
            Ok(LiveParams {
                include_drafts: true,
                tag: Some("t".into()),
            })
        );
    }

    #[test]
    fn refuses_unknown_names_and_bad_values() {
        assert_eq!(
            parse(&[("query", "*")]),
            Err(ParamError::Unknown(vec!["query".into()]))
        );
        assert!(matches!(
            parse(&[("waitFor", "now")]),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert!(matches!(
            parse(&[("includeDrafts", "yes")]),
            Err(ParamError::NotBoolean { .. })
        ));
    }
}
