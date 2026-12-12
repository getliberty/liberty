//! [`Outcome`]: how a request ended, as `liberty.outcome` names it on the
//! tenant counter and `error.type` names a server error on the HTTP
//! histogram. Derived from the response status alone, so every answer has
//! exactly one outcome whichever layer produced it (the router, the auth
//! rules, the admission bounds or the handler): one count, two views.

use http::StatusCode;

use crate::telemetry::{Attribute, AttributeValue};
use liberty_core::telemetry::AttributeKey;

/// How a request ended: a closed set, so a series per outcome is bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Outcome {
    /// Served as asked: 1xx, 2xx and 3xx (a 304 serves the cached copy).
    Ok,
    /// 400: the request is malformed or invalid.
    BadRequest,
    /// 401: no valid credentials.
    Unauthorized,
    /// 403: the credentials do not allow it.
    Forbidden,
    /// 404: no such route, project, dataset or document.
    NotFound,
    /// 409: a conflicting write (a revision or id mismatch).
    Conflict,
    /// 413: a body over its endpoint's limit.
    TooLarge,
    /// Any other 4xx (405, 412, 416, 429, …).
    ClientError,
    /// 501: an endpoint Liberty does not implement.
    NotImplemented,
    /// 503: shed at an admission gate or a busy pool.
    Overloaded,
    /// 504, or Sanity's 524: past a deadline.
    Timeout,
    /// 500 and any other 5xx: a server failure.
    Internal,
}

impl Outcome {
    /// The outcome of a response with `status`. `O(1)`.
    pub(crate) fn of(status: StatusCode) -> Self {
        match status.as_u16() {
            100..=399 => Self::Ok,
            400 => Self::BadRequest,
            401 => Self::Unauthorized,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            409 => Self::Conflict,
            413 => Self::TooLarge,
            501 => Self::NotImplemented,
            503 => Self::Overloaded,
            504 | 524 => Self::Timeout,
            402..=499 => Self::ClientError,
            _ => Self::Internal,
        }
    }

    /// The outcome as exported.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::BadRequest => "bad_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::TooLarge => "too_large",
            Self::ClientError => "client_error",
            Self::NotImplemented => "not_implemented",
            Self::Overloaded => "overloaded",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
        }
    }

    /// Whether the server failed the request (a 5xx): what `error.type`
    /// and an error span status mark (HTTP semconv: a 4xx is the
    /// client's, not a server error).
    pub(crate) fn is_server_error(self) -> bool {
        Self::SERVER_ERRORS.contains(&self)
    }

    pub(crate) const SERVER_ERRORS: [Self; 4] = [
        Self::NotImplemented,
        Self::Overloaded,
        Self::Timeout,
        Self::Internal,
    ];

    /// `liberty.outcome`.
    pub(crate) const fn attribute(self) -> Attribute {
        Attribute {
            key: AttributeKey::LibertyOutcome,
            value: AttributeValue::Static(self.as_str()),
        }
    }

    /// `error.type`, for a server error only.
    pub(crate) fn error_type(self) -> Option<Attribute> {
        self.is_server_error().then_some(Attribute {
            key: AttributeKey::ErrorType,
            value: AttributeValue::Static(self.as_str()),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use http::StatusCode;

    use super::Outcome;

    #[test]
    fn every_status_has_one_outcome_and_server_errors_are_5xx() {
        let mut names = BTreeSet::new();
        for code in 100..=599 {
            let status = StatusCode::from_u16(code).unwrap();
            let outcome = Outcome::of(status);
            assert_eq!(
                outcome.is_server_error(),
                status.is_server_error(),
                "{code}"
            );
            assert_eq!(
                outcome.error_type().is_some(),
                status.is_server_error(),
                "{code}"
            );
            names.insert(outcome.as_str());
        }
        assert_eq!(names.len(), 12, "{names:?}");
        for (code, name) in [
            (401, "unauthorized"),
            (403, "forbidden"),
            (404, "not_found"),
            (503, "overloaded"),
            (504, "timeout"),
            (524, "timeout"),
            (304, "ok"),
            (429, "client_error"),
        ] {
            let status = StatusCode::from_u16(code).unwrap();
            assert_eq!(Outcome::of(status).as_str(), name, "{code}");
        }
    }
}
