//! Errors raised while parsing transform parameters and asset identifiers.

/// A query string, asset id or CDN path that is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParamError {
    /// A known parameter appeared more than once.
    #[error("parameter `{0}` is given more than once")]
    Duplicate(String),
    /// A known parameter has a value outside its domain.
    #[error("invalid value `{value}` for parameter `{param}`: expected {expected}")]
    InvalidValue {
        /// The parameter name as it appears in the URL (`w`, `fit`, …).
        param: &'static str,
        /// The offending value, after percent-decoding.
        value: String,
        /// A human-readable description of the accepted values.
        expected: &'static str,
    },
    /// A known numeric parameter is outside its range (only under a rejecting policy).
    #[error("value `{value}` for parameter `{param}` is out of range: expected {expected}")]
    OutOfRange {
        /// The parameter name as it appears in the URL.
        param: &'static str,
        /// The offending value, after percent-decoding.
        value: String,
        /// A human-readable description of the accepted values.
        expected: &'static str,
        /// The range's lower bound as the CDN words it (`0`).
        min: String,
        /// The range's upper bound as the CDN words it (`1`).
        max: String,
    },
    /// Two parameters contradict each other (for example `min-w` > `max-w`).
    #[error("conflicting parameters: {0}")]
    Conflict(&'static str),
    /// A valid Sanity value that Liberty does not implement.
    #[error("unsupported value `{value}` for parameter `{param}`")]
    Unsupported {
        /// The parameter name.
        param: &'static str,
        /// The unsupported value.
        value: String,
    },
    /// A validated number does not fit its field: the parameter table is wrong.
    #[error("value `{value}` for parameter `{param}` does not fit its field")]
    Narrowing {
        /// The parameter name.
        param: &'static str,
        /// The offending value.
        value: String,
        /// Why the conversion failed.
        #[source]
        source: std::num::TryFromIntError,
    },
    /// An asset id such as `image-<hash>-<w>x<h>-<ext>` is malformed.
    #[error("malformed asset id `{0}`, expected `image-<hash>-<width>x<height>-<ext>`")]
    MalformedAssetId(String),
    /// A CDN path such as `/images/<project>/<dataset>/<file>` is malformed.
    #[error(
        "malformed image path `{0}`, expected `/images/<projectId>/<dataset>/<hash>-<width>x<height>.<ext>`"
    )]
    MalformedPath(String),
}

impl ParamError {
    /// Shorthand for [`ParamError::InvalidValue`].
    pub(crate) fn invalid(param: &'static str, value: &str, expected: &'static str) -> Self {
        Self::InvalidValue {
            param,
            value: value.to_owned(),
            expected,
        }
    }
}
