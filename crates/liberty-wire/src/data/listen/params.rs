//! URL parameters of `GET /v{v}/data/listen/{dataset}`. Unknown parameters are refused (as a
//! `channelError` on the stream).

use serde_json::Map;

use super::events::ListenVisibility;
use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, choice, dollar_param, flag, parse_known};

/// The parsed URL parameters of a listen request.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per documented wire flag (wire-protocol.md §6.1)"
)]
pub struct ListenParams {
    /// `query`: only its top-level filter selects documents.
    pub query: Option<String>,
    /// `$name=<JSON>` values, keyed without the `$`.
    pub params: Map<String, serde_json::Value>,
    /// `includeResult` (absent means `false`: the client omits falsy values).
    pub include_result: bool,
    /// `includePreviousRevision`.
    pub include_previous_revision: bool,
    /// `includeMutations` (default `true`).
    pub include_mutations: bool,
    /// `includeAllVersions` (ignored before release versions exist).
    pub include_all_versions: bool,
    /// `visibility` (default `transaction`).
    pub visibility: ListenVisibility,
    /// `effectFormat=mendoza`: events carry `effects`.
    pub mendoza_effects: bool,
    /// `enableResume`: `Last-Event-ID` resumes the stream.
    pub enable_resume: bool,
    /// `lastEventId` (the `Last-Event-ID` header wins over it).
    pub last_event_id: Option<String>,
    /// `tag`.
    pub tag: Option<String>,
    /// `evs_preamble` (any value): the stream starts with a padding comment.
    pub preamble: bool,
}

impl Default for ListenParams {
    fn default() -> Self {
        Self {
            query: None,
            params: Map::new(),
            include_result: false,
            include_previous_revision: false,
            include_mutations: true,
            include_all_versions: false,
            visibility: ListenVisibility::Transaction,
            mendoza_effects: false,
            enable_resume: false,
            last_event_id: None,
            tag: None,
            preamble: false,
        }
    }
}

/// The values `visibility` accepts, in [`ListenVisibility`] order.
const VISIBILITY: &[&str] = &["transaction", "query"];

/// The values `effectFormat` accepts.
const EFFECT_FORMAT: &[&str] = &["mendoza"];

impl ListenParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    /// Value errors are reported first; then every unknown name at once.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        parse_known(pairs, |parsed: &mut Self, name, value| {
            if dollar_param(&mut parsed.params, name, value)? {
                return Ok(true);
            }
            let flag = |name| flag(name, value, Bare::NotBoolean);
            match name {
                "query" => parsed.query = Some(value.to_owned()),
                "includeResult" => parsed.include_result = flag("includeResult")?,
                "includePreviousRevision" => {
                    parsed.include_previous_revision = flag("includePreviousRevision")?;
                }
                "includeMutations" => parsed.include_mutations = flag("includeMutations")?,
                "includeAllVersions" => parsed.include_all_versions = flag("includeAllVersions")?,
                "visibility" => {
                    parsed.visibility = match choice("visibility", value, VISIBILITY)? {
                        0 => ListenVisibility::Transaction,
                        _ => ListenVisibility::Query,
                    };
                }
                "effectFormat" => {
                    choice("effectFormat", value, EFFECT_FORMAT)?;
                    parsed.mendoza_effects = true;
                }
                "enableResume" => parsed.enable_resume = flag("enableResume")?,
                "lastEventId" => parsed.last_event_id = Some(value.to_owned()),
                "tag" => parsed.tag = Some(value.to_owned()),
                "evs_preamble" => parsed.preamble = true,
                _ => return Ok(false),
            }
            Ok(true)
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(list: &[(&str, &str)]) -> Result<ListenParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        ListenParams::parse(&pairs)
    }

    #[test]
    fn absent_flags_take_the_documented_defaults() {
        let parsed = parse(&[("query", "*")]).unwrap();
        assert!(!parsed.include_result && parsed.include_mutations);
        assert_eq!(parsed.visibility, ListenVisibility::Transaction);
    }

    #[test]
    fn parses_studio_listener_options() {
        let parsed = parse(&[
            ("tag", "sanity.studio.document.pair-listener"),
            ("query", "*[_id in $ids]"),
            ("$ids", "[\"a\"]"),
            ("includeResult", "false"),
            ("includeAllVersions", "true"),
            ("visibility", "query"),
            ("effectFormat", "mendoza"),
            ("enableResume", "true"),
            ("lastEventId", "tx#a"),
            ("evs_preamble", ""),
        ])
        .unwrap();
        assert_eq!(parsed.params["ids"], json!(["a"]));
        assert!(parsed.include_all_versions && parsed.enable_resume && parsed.preamble);
        assert!(parsed.mendoza_effects);
        assert_eq!(parsed.visibility, ListenVisibility::Query);
        assert_eq!(parsed.last_event_id.as_deref(), Some("tx#a"));
    }

    #[test]
    fn refuses_unknown_names_and_bad_values() {
        assert_eq!(
            parse(&[("query", "*"), ("foo", "1"), ("bar", "")]),
            Err(ParamError::Unknown(vec!["foo".into(), "bar".into()]))
        );
        assert!(matches!(
            parse(&[("visibility", "sometimes")]),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert!(matches!(
            parse(&[("effectFormat", "jsonpatch")]),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert!(matches!(
            parse(&[("includeAllVersions", "maybe")]),
            Err(ParamError::NotBoolean { .. })
        ));
    }
}
