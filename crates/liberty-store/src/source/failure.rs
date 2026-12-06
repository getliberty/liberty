//! Which failures of a pushed statement the unpushed plan can fix (task
//! R2).
//!
//! Re-running a scan unpushed only helps when the pushed SQL itself was
//! wrong: PostgreSQL rejected it or failed to evaluate it. The classes that
//! say so are listed (`SqlStateClass::Statement`, an allowlist), so a SQLSTATE class nobody looked at
//! is the scan's error, never a silent retry that doubles the database's
//! work.

use crate::error::StoreError;
use crate::sqlstate::SqlStateClass;

/// Why a pushed statement failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The statement's own SQL failed (a SQLSTATE of
    /// [`SqlStateClass::Statement`]): the unpushed plan may succeed.
    Plan,
    /// Anything else: the connection (08), the transaction (25, 40),
    /// resources (53), object state (55), an operator or timeout (57), the
    /// system (58, XX), or no database error at all (pool timeout, I/O,
    /// decoding, the scan limits).
    Environment,
}

impl Failure {
    /// The kind of `error`.
    pub(crate) fn of(error: &StoreError) -> Self {
        let StoreError::Database(sqlx::Error::Database(database)) = error else {
            return Self::Environment;
        };
        match database.code() {
            Some(code) if SqlStateClass::of(&code) == SqlStateClass::Statement => Self::Plan,
            _ => Self::Environment,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::error::Error as StdError;
    use std::fmt;

    use sqlx::error::{DatabaseError, ErrorKind};

    use super::Failure;
    use crate::error::{ScanLimitKind, StoreError};

    /// A database error with only a SQLSTATE.
    #[derive(Debug)]
    struct Sqlstate(&'static str);

    impl fmt::Display for Sqlstate {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "SQLSTATE {}", self.0)
        }
    }

    impl StdError for Sqlstate {}

    impl DatabaseError for Sqlstate {
        fn message(&self) -> &str {
            self.0
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.0))
        }
        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    fn failure(code: &'static str) -> Failure {
        Failure::of(&StoreError::from(sqlx::Error::Database(Box::new(
            Sqlstate(code),
        ))))
    }

    #[test]
    fn statement_classes_fall_back() {
        for code in [
            "22P02", "42883", "0A000", "2F005", "38001", "39P01", "54001", "P0001",
        ] {
            assert_eq!(failure(code), Failure::Plan, "{code}");
        }
    }

    #[test]
    fn environment_classes_and_unknown_classes_do_not() {
        for code in [
            "08006", "25P02", "40001", "53200", "55P03", "57014", "58030", "XX000", "HV000",
        ] {
            assert_eq!(failure(code), Failure::Environment, "{code}");
        }
    }

    #[test]
    fn errors_outside_the_database_are_environment() {
        let timeout = StoreError::from(sqlx::Error::PoolTimedOut);
        assert_eq!(Failure::of(&timeout), Failure::Environment);
        let limit = StoreError::ScanTooLarge {
            kind: ScanLimitKind::Rows,
            limit: 1,
        };
        assert_eq!(Failure::of(&limit), Failure::Environment);
    }
}
