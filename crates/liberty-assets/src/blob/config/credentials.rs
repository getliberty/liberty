//! [`S3Credentials`]: the S3 access key pair, read only from
//! `LIBERTY_S3_ACCESS_KEY` and `LIBERTY_S3_SECRET_KEY` (never from the
//! URL, never from `AWS_*`). `Debug` shows neither value.

use std::env::VarError;
use std::fmt;

use crate::blob::BlobConfigError;

/// The access key id variable.
const ACCESS_KEY: &str = "LIBERTY_S3_ACCESS_KEY";
/// The secret access key variable.
const SECRET_KEY: &str = "LIBERTY_S3_SECRET_KEY";

/// An S3 access key pair.
#[derive(Clone)]
pub(super) struct S3Credentials {
    pub(super) key_id: String,
    pub(super) secret: String,
}

impl S3Credentials {
    /// Reads `LIBERTY_S3_ACCESS_KEY` and `LIBERTY_S3_SECRET_KEY`.
    pub(super) fn from_env() -> Result<Self, BlobConfigError> {
        Self::from_lookup(std::env::var)
    }

    fn from_lookup(
        lookup: impl Fn(&'static str) -> Result<String, VarError>,
    ) -> Result<Self, BlobConfigError> {
        let read = |variable| {
            lookup(variable)
                .map_err(|source| BlobConfigError::CredentialsMissing { variable, source })
        };
        Ok(Self {
            key_id: read(ACCESS_KEY)?,
            secret: read(SECRET_KEY)?,
        })
    }
}

impl fmt::Debug for S3Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Credentials")
            .field("key_id", &liberty_core::REDACTED)
            .field("secret", &liberty_core::REDACTED)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::env::VarError;

    use super::{ACCESS_KEY, S3Credentials, SECRET_KEY};
    use crate::blob::BlobConfigError;

    #[test]
    fn both_variables_are_required_and_never_printed() {
        let credentials = S3Credentials::from_lookup(|variable| match variable {
            ACCESS_KEY => Ok("AKIDEXAMPLE".to_owned()),
            SECRET_KEY => Ok("wJalrXUtnFEMI".to_owned()),
            _ => Err(VarError::NotPresent),
        })
        .expect("both set");
        let debug = format!("{credentials:?}");
        assert!(
            !debug.contains("AKIDEXAMPLE") && !debug.contains("wJalrXUtnFEMI"),
            "{debug}"
        );

        let missing = S3Credentials::from_lookup(|variable| match variable {
            ACCESS_KEY => Ok("AKIDEXAMPLE".to_owned()),
            _ => Err(VarError::NotPresent),
        });
        assert!(matches!(
            missing,
            Err(BlobConfigError::CredentialsMissing {
                variable: SECRET_KEY,
                ..
            })
        ));
    }
}
