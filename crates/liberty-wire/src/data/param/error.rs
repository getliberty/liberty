//! Why a URL query string is refused: one typed outcome per Sanity error
//! the data endpoints send for their parameters. `liberty-api` maps each onto its error row; except for
//! [`ParamError::Unknown`], the texts here are the `description`s.

use std::fmt;

/// A URL query parameter problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamError {
    /// Parameters the endpoint does not know, in request order
    /// (`httpUnknownQueryStringParameters` with `names`).
    Unknown(Vec<String>),
    /// A `$name` value that is not JSON, such as an unquoted string
    /// (`httpInvalidQueryParamsError`).
    InvalidJson {
        /// The parameter name, with its `$`.
        name: String,
        /// The value as received.
        value: String,
        /// What the JSON parser reported.
        reason: String,
    },
    /// A flag whose value is not `true` or `false` (`validationError`).
    NotBoolean {
        /// The parameter name.
        name: &'static str,
        /// The value as received.
        value: String,
    },
    /// A parameter that needs a value was sent bare (`validationError`).
    MissingValue {
        /// The parameter name.
        name: &'static str,
    },
    /// A parameter allowed once was sent more than once (`validationError`).
    Repeated {
        /// The parameter name.
        name: &'static str,
    },
    /// A value its parameter's type refuses, such as a malformed
    /// `transactionId` (`validationError`).
    Invalid {
        /// The parameter name.
        name: &'static str,
        /// The value as received.
        value: String,
        /// Why the type refused it.
        reason: String,
    },
    /// Exactly one of several parameters is required, and `given` were
    /// sent, such as a history documents read with no point or with two
    /// (`validationError`).
    NotOneOf {
        /// The parameters, one of which is required.
        names: &'static [&'static str],
        /// How many of them were sent.
        given: usize,
    },
    /// A number outside the parameter's range, such as a history events
    /// `limit` of 101 (`httpInvalidQueryParamsError`).
    OutOfRange {
        /// The parameter name.
        name: &'static str,
        /// The smallest accepted value.
        min: usize,
        /// The largest accepted value.
        max: usize,
    },
    /// A value outside the parameter's choices (`validationError`).
    InvalidChoice {
        /// The parameter name.
        name: &'static str,
        /// The value as received.
        value: String,
        /// The accepted values.
        expected: &'static [&'static str],
    },
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The wire text ("Unknown query parameter …") is rendered by
            // `liberty_api::ApiError::UnknownQueryParameters`, its one home.
            Self::Unknown(names) => write!(f, "unknown query parameters {names:?}"),
            Self::InvalidJson {
                name,
                value,
                reason,
            } => write!(
                f,
                "Unable to parse value of \"{name}={value}\". Please quote string values ({reason})."
            ),
            Self::NotBoolean { name, value } => {
                write!(f, "{name} must be `true` or `false`, got {value:?}")
            }
            Self::MissingValue { name } => write!(f, "{name} needs a value (`true` or `false`)"),
            Self::Invalid {
                name,
                value,
                reason,
            } => write!(f, "{name} {value:?} is invalid: {reason}"),
            Self::OutOfRange { name, min, max } => {
                write!(f, "{name} must be between {min} and {max}")
            }
            Self::Repeated { name } => write!(f, "{name} can only occur once"),
            Self::NotOneOf { names, given } => write!(
                f,
                "exactly one of {} is required, got {given}",
                names.join(", ")
            ),
            Self::InvalidChoice {
                name,
                value,
                expected,
            } => write!(f, "{name} must be one of {expected:?}, got {value:?}"),
        }
    }
}

impl std::error::Error for ParamError {}

#[cfg(test)]
mod tests {
    use super::ParamError;

    #[test]
    fn invalid_json_asks_to_quote_strings() {
        let error = ParamError::InvalidJson {
            name: "$beer".into(),
            value: "Headroom".into(),
            reason: "expected value at line 1 column 1".into(),
        };
        assert_eq!(
            error.to_string(),
            r#"Unable to parse value of "$beer=Headroom". Please quote string values (expected value at line 1 column 1)."#
        );
    }
}
