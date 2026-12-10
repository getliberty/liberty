//! [`CdnQuery`]: the query string of a CDN request, as received.

/// The undecoded query string of a CDN request (transform parameters,
/// `dl`), without the leading `?`. Parsed once by
/// `liberty_image::params::TransformParams::parse` (M4 Task A10); never
/// interpreted as anything else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdnQuery(String);

impl CdnQuery {
    /// The query string a request carried (`None`: the URL had no `?`,
    /// which means no parameters, the same as an empty query).
    pub fn new(query: Option<&str>) -> Self {
        match query {
            Some(query) => Self(query.to_owned()),
            None => Self::default(),
        }
    }

    /// The query string, for the parser.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
