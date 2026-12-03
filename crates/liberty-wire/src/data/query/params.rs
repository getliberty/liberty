//! URL parameters of `GET|POST /v{v}/data/query/{dataset}`. Unknown parameters are ignored: the client
//! sends options Liberty has no use for (`lastLiveEventId`, `variant`, …)
//! and the reference does not refuse them (OQ-R4).

use serde_json::Map;

use super::source_map::ResultSourceMapMode;
use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, choice, dollar_param, flag};

/// The parsed URL parameters of a query request.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryParams {
    /// `query` (GET; a POST carries it in the body).
    pub query: Option<String>,
    /// `$name=<JSON>` values, keyed without the `$`.
    pub params: Map<String, serde_json::Value>,
    /// `perspective`, unparsed (its meaning depends on the API version).
    pub perspective: Option<String>,
    /// `returnQuery` (default `true`).
    pub return_query: Option<bool>,
    /// `explain`.
    pub explain: Option<Explain>,
    /// `resultSourceMap`: `true` or `withKeyArraySelector` (absent or `false`
    /// omits the source map from the response).
    pub result_source_map: Option<ResultSourceMapMode>,
    /// `cacheMode`: `noStale` opts out of shared edge caching; unknown values
    /// are ignored per OQ-R4.
    pub cache_mode: Option<CacheMode>,
    /// `tag`: a log tag with no semantics.
    pub tag: Option<String>,
}

/// What `cacheMode` asks for on `/data/query`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMode {
    /// `cacheMode=noStale`: never serve or store stale shared-edge responses.
    NoStale,
}

/// What `explain` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Explain {
    /// `explain=true`: the plan next to the result.
    WithResult,
    /// `explain=only`: the plan, with `result: null`.
    Only,
}

/// The values `explain` accepts, in [`Explain`] order.
const EXPLAIN: &[&str] = &["true", "only"];

/// The values `resultSourceMap` accepts.
const RESULT_SOURCE_MAP: &[&str] = &["true", "false", "withKeyArraySelector"];

impl QueryParams {
    /// Parses the URL query string's `(name, value)` pairs, in order. A
    /// repeated parameter keeps its last value.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut parsed = Self::default();
        for (name, value) in pairs {
            if dollar_param(&mut parsed.params, name, value)? {
                continue;
            }
            match name.as_str() {
                "query" => parsed.query = Some(value.clone()),
                "perspective" => parsed.perspective = Some(value.clone()),
                "returnQuery" => {
                    parsed.return_query = Some(flag("returnQuery", value, Bare::NotBoolean)?);
                }
                "explain" => {
                    parsed.explain = Some(match choice("explain", value, EXPLAIN)? {
                        0 => Explain::WithResult,
                        _ => Explain::Only,
                    });
                }
                "resultSourceMap" => {
                    parsed.result_source_map =
                        match choice("resultSourceMap", value, RESULT_SOURCE_MAP)? {
                            0 => Some(ResultSourceMapMode::Index),
                            1 => None,
                            _ => Some(ResultSourceMapMode::WithKeyArraySelector),
                        };
                }
                "cacheMode" => {
                    parsed.cache_mode = (value == "noStale").then_some(CacheMode::NoStale);
                }
                "tag" => parsed.tag = Some(value.clone()),
                // FIXME(compat-variants): front-end variant delivery params
                // (`variant=<id>`, repeated `variantCondition=<key>:<value>`)
                // are accepted and ignored alongside CDN options and unknown parameters. Studio
                // does not send them (it queries definitions and membership via
                // `perspective=raw` + `sanity::partOfVariant`), and runtime
                // variant overlay semantics (priority tie-breaking, condition
                // matching, missing-variant fallback) have no oracle fixture
                // yet. Wire into perspective overlay once recorded.
                _ => {}
            }
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn parses_every_documented_parameter() {
        let parsed = QueryParams::parse(&pairs(&[
            ("tag", "sanity.studio"),
            ("query", "*[_id == $id]"),
            ("$id", "\"a\""),
            ("$n", "3"),
            ("perspective", "drafts"),
            ("returnQuery", "false"),
            ("explain", "only"),
            ("resultSourceMap", "true"),
            ("cacheMode", "noStale"),
            ("variant", "var-one"),
            ("variantCondition", "zone:west"),
            ("variantCondition", "tier:a"),
        ]))
        .unwrap();
        assert_eq!(parsed.query.as_deref(), Some("*[_id == $id]"));
        assert_eq!(parsed.params["id"], json!("a"));
        assert_eq!(parsed.params["n"], json!(3));
        assert_eq!(parsed.perspective.as_deref(), Some("drafts"));
        assert_eq!(parsed.return_query, Some(false));
        assert_eq!(parsed.explain, Some(Explain::Only));
        assert_eq!(parsed.result_source_map, Some(ResultSourceMapMode::Index));
        assert_eq!(parsed.cache_mode, Some(CacheMode::NoStale));
        assert_eq!(parsed.tag.as_deref(), Some("sanity.studio"));

        let unknown_cache_mode = QueryParams::parse(&pairs(&[("cacheMode", "custom")])).unwrap();
        assert_eq!(unknown_cache_mode.cache_mode, None);

        let keyed =
            QueryParams::parse(&pairs(&[("resultSourceMap", "withKeyArraySelector")])).unwrap();
        assert_eq!(
            keyed.result_source_map,
            Some(ResultSourceMapMode::WithKeyArraySelector)
        );
        let disabled = QueryParams::parse(&pairs(&[("resultSourceMap", "false")])).unwrap();
        assert_eq!(disabled.result_source_map, None);
    }

    #[test]
    fn refuses_unquoted_strings_and_bad_options() {
        assert!(matches!(
            QueryParams::parse(&pairs(&[("$beer", "Headroom")])),
            Err(ParamError::InvalidJson { .. })
        ));
        assert!(matches!(
            QueryParams::parse(&pairs(&[("explain", "yes")])),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert!(matches!(
            QueryParams::parse(&pairs(&[("resultSourceMap", "yes")])),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert!(matches!(
            QueryParams::parse(&pairs(&[("returnQuery", "no")])),
            Err(ParamError::NotBoolean { .. })
        ));
    }
}
