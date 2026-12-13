//! Preserve the Studio wire contract for password authentication failures.

use liberty_auth::{LoginError, PasswordError};
use liberty_store::AccessError;

use crate::error::ApiError;

pub(in crate::routes::auth) fn login_error(error: LoginError) -> ApiError {
    match error {
        LoginError::InvalidCredentials => ApiError::Unauthorized {
            message: error.to_string(),
            error_code: None,
        },
        LoginError::Throttled(throttled) => ApiError::Throttled {
            retry_after: throttled.retry_after,
        },
        LoginError::Password(PasswordError::Busy) => ApiError::Overloaded(None),
        LoginError::Access(AccessError::Store(store)) => store.into(),
        other => ApiError::internal(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use http::StatusCode;

    use super::*;

    #[test]
    fn verifier_busy_sheds_load_as_503_overloaded() {
        let error = login_error(LoginError::Password(PasswordError::Busy));
        assert_eq!(error, ApiError::Overloaded(None));
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
