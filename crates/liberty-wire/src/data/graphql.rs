//! URL parameters of GraphQL execution, `GET|POST /v{v}/graphql/{dataset}/{tag}`
//! (oracle fixture
//! `conformance/fixtures/oracle/graphql-url-params.json`):
//!
//! Both GET and POST accept `query`, `operationName`, `variables`,
//! `perspective` and `tag` in the URL query string (on POST, URL parameters
//! take precedence over the JSON body). Known names may occur at most once;
//! unknown query parameters (e.g. `?unknownParam=1`) are ignored, matching
//! hosted Sanity.

use crate::data::param::ParamError;
use crate::data::param::scalar::once;

/// The parsed URL parameters of a GraphQL execution request. Values are
/// kept as sent: `variables` is decoded (and refused in GraphQL's own error
/// envelope) only after the dataset's access check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GraphqlParams {
    /// `query`: the operation text (on POST, takes precedence over body `query`).
    pub query: Option<String>,
    /// `operationName`: which operation of `query` to run.
    pub operation_name: Option<String>,
    /// `variables`: the variables as JSON text.
    pub variables: Option<String>,
    /// `perspective`: the read perspective, as sent.
    pub perspective: Option<String>,
    /// `tag`: the request tag (accepted, no semantics).
    pub tag: Option<String>,
}

impl GraphqlParams {
    /// A GET's URL parameters: known names once each; unknown names ignored.
    pub fn parse_get(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        parse(pairs)
    }

    /// A POST's URL parameters: known names once each (URL overrides body);
    /// unknown names ignored.
    pub fn parse_post(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        parse(pairs)
    }
}

fn parse(pairs: &[(String, String)]) -> Result<GraphqlParams, ParamError> {
    let mut parsed = GraphqlParams::default();
    for (name, value) in pairs {
        let value = value.clone();
        match name.as_str() {
            "query" => once(&mut parsed.query, "query", value)?,
            "operationName" => once(&mut parsed.operation_name, "operationName", value)?,
            "variables" => once(&mut parsed.variables, "variables", value)?,
            "perspective" => once(&mut parsed.perspective, "perspective", value)?,
            "tag" => once(&mut parsed.tag, "tag", value)?,
            // Hosted Sanity ignores unknown GraphQL URL query parameters (200),
            // see `conformance/fixtures/oracle/graphql-url-params.json`.
            _ => {}
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn get_and_post_accept_operation_and_options_and_ignore_unknown_params() {
        let all = pairs(&[
            ("query", "{ a }"),
            ("operationName", "Op"),
            ("variables", "{}"),
            ("perspective", "drafts"),
            ("tag", "t"),
            ("unknownParam", "1"),
        ]);
        let expected = GraphqlParams {
            query: Some("{ a }".into()),
            operation_name: Some("Op".into()),
            variables: Some("{}".into()),
            perspective: Some("drafts".into()),
            tag: Some("t".into()),
        };
        assert_eq!(GraphqlParams::parse_get(&all), Ok(expected.clone()));
        assert_eq!(GraphqlParams::parse_post(&all), Ok(expected));
    }

    #[test]
    fn every_known_name_occurs_at_most_once() {
        for name in ["query", "operationName", "variables", "perspective", "tag"] {
            let repeated = pairs(&[(name, "a"), (name, "b")]);
            assert!(
                matches!(
                    GraphqlParams::parse_get(&repeated),
                    Err(ParamError::Repeated { name: n }) if n == name
                ),
                "GET {name}"
            );
            assert!(
                matches!(
                    GraphqlParams::parse_post(&repeated),
                    Err(ParamError::Repeated { name: n }) if n == name
                ),
                "POST {name}"
            );
        }
    }
}
