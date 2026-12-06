//! What a failed database call means, read once from `sqlx::Error` and its
//! SQLSTATE: the one classification that the pushdown fallback
//! (`source::failure`) and [`StoreError`](crate::StoreError)'s typed
//! overload, timeout and outage variants share; and [`ErrorType`], what
//! telemetry may say about one.

use std::borrow::Cow;
use std::fmt;

use crate::error::StoreError;

/// PostgreSQL refused a lock (including a `lock_timeout`).
pub(crate) const LOCK_NOT_AVAILABLE: &str = "55P03";

const IDLE_IN_TRANSACTION_TIMEOUT: &str = "25P03";

/// Match an exact SQLSTATE, excluding transport and client failures.
pub(crate) fn has_code(error: &sqlx::Error, expected: &str) -> bool {
    error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == expected)
}

/// The SQLSTATE class (the code's first two characters) of a database
/// error, for the classes the store acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlStateClass {
    /// A class that blames the statement's own SQL: data exception (22,
    /// e.g. a cast of a stored value), syntax or access rule (42), feature
    /// not supported (0A), SQL routine (2F), external routine (38, 39),
    /// program limit (54, e.g. a statement too complex) and PL/pgSQL (P0, a
    /// `RAISE` in one of the `liberty_sql` functions).
    Statement,
    /// Connection exception (08).
    Connection,
    /// Invalid transaction state (25).
    TransactionState,
    /// Insufficient resources (53).
    Resources,
    /// Operator intervention (57): cancels, timeouts, shutdowns.
    Operator,
    /// Any other class (transaction rollback 40, object state 55, system
    /// 58, internal XX, …).
    Other,
}

impl SqlStateClass {
    /// The class of `code` (a five-character SQLSTATE).
    pub(crate) fn of(code: &str) -> Self {
        match code.get(..2) {
            Some("22" | "42" | "0A" | "2F" | "38" | "39" | "54" | "P0") => Self::Statement,
            Some("08") => Self::Connection,
            Some("25") => Self::TransactionState,
            Some("53") => Self::Resources,
            Some("57") => Self::Operator,
            _ => Self::Other,
        }
    }
}

/// What a database failure means for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Condition {
    /// No connection could be had: the pool's acquire timeout passed, or
    /// PostgreSQL refused one (`53300 too_many_connections`). Load, not a
    /// bug: retry later.
    Overloaded,
    /// PostgreSQL ended a statement at a time limit: `57014`
    /// (`statement_timeout`; the store cancels nothing else) or `25P03`
    /// (`idle_in_transaction_session_timeout`).
    TimedOut,
    /// The database cannot be reached or went away: I/O, TLS, a closed
    /// pool, a connection exception (08) or a shutdown (`57P01`–`57P03`).
    Unavailable,
    /// Anything else: a bug, a schema problem or a statement's own SQL.
    Failed,
}

impl Condition {
    /// The condition of `error`.
    pub(crate) fn of(error: &sqlx::Error) -> Self {
        match error {
            sqlx::Error::PoolTimedOut => Self::Overloaded,
            sqlx::Error::Io(_) | sqlx::Error::Tls(_) | sqlx::Error::PoolClosed => Self::Unavailable,
            sqlx::Error::Database(database) => database
                .code()
                .map_or(Self::Failed, |code| Self::of_code(&code)),
            // Decoding, protocol and configuration errors are bugs.
            _ => Self::Failed,
        }
    }

    fn of_code(code: &str) -> Self {
        match (SqlStateClass::of(code), code) {
            (_, "53300") => Self::Overloaded,
            (_, "57014" | IDLE_IN_TRANSACTION_TIMEOUT) => Self::TimedOut,
            (SqlStateClass::Connection, _) | (_, "57P01" | "57P02" | "57P03") => Self::Unavailable,
            _ => Self::Failed,
        }
    }
}

/// Whether `error` is PostgreSQL ending an idle transaction's session
/// (`25P03`, `idle_in_transaction_session_timeout`).
pub(crate) fn is_idle_in_transaction_timeout(error: &sqlx::Error) -> bool {
    has_code(error, IDLE_IN_TRANSACTION_TIMEOUT)
}

/// Whether `error` is the write path's chain assertion (`OL900`, raised by
/// `liberty_write.sequence`): stamping would reorder or skip a
/// transaction, so the dataset's stamping must stop.
pub(crate) fn is_chain_violation(error: &sqlx::Error) -> bool {
    has_code(error, "OL900")
}

/// PostgreSQL rejected a JSON object with repeated keys before conversion to JSONB.
pub(crate) fn is_duplicate_json_key(error: &sqlx::Error) -> bool {
    has_code(error, "22030")
}

/// Whether `error` is a unique-constraint violation (a taken name or id,
/// which the caller turns into its typed outcome).
pub(crate) fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|error| error.kind() == sqlx::error::ErrorKind::UniqueViolation)
}

/// Whether `error` is a foreign-key violation (the parent row went away
/// between the statement's check and its write).
pub(crate) fn is_foreign_key_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|error| error.kind() == sqlx::error::ErrorKind::ForeignKeyViolation)
}

/// Whether `error` is a `CHECK` constraint violation (`23514`).
pub(crate) fn is_check_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|error| error.kind() == sqlx::error::ErrorKind::CheckViolation)
}

/// The violated constraint's name, if `error` is a database error that
/// reports one (the caller turns a known name into its typed outcome).
pub(crate) fn constraint_name(error: &sqlx::Error) -> Option<&str> {
    error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
}

/// The `error.type` of a failed database call in a span or log event: its
/// SQLSTATE (`P0001`, `40P01`), or the kind of failure that has none
/// (`pool_timed_out`, `io`). Never the server's message: PostgreSQL quotes
/// values in it (`invalid input syntax for type …: "<value>"`, a `RAISE`
/// naming document ids), and telemetry carries no content (plan
/// `2026-12-04-observability` §5). The full error stays in the caller's
/// error chain, or is reported by this type where the caller recovers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ErrorType<'a>(Option<&'a sqlx::Error>);

impl<'a> ErrorType<'a> {
    /// The type of `error`.
    pub(crate) fn of(error: &'a sqlx::Error) -> Self {
        Self(Some(error))
    }

    /// The type of `error`: its database error's, else `store`.
    pub(crate) fn of_store(error: &'a StoreError) -> Self {
        match error {
            StoreError::RefusedWrite(failure) => Self::of(&failure.source),
            StoreError::Database(error)
            | StoreError::Overloaded(error)
            | StoreError::TimedOut(error)
            | StoreError::Unavailable(error) => Self::of(error),
            _ => Self(None),
        }
    }

    fn name(self) -> Cow<'a, str> {
        let Some(error) = self.0 else {
            return Cow::Borrowed("store");
        };
        Cow::Borrowed(match error {
            sqlx::Error::Database(database) => {
                return database.code().unwrap_or(Cow::Borrowed("database"));
            }
            sqlx::Error::PoolTimedOut => "pool_timed_out",
            sqlx::Error::PoolClosed => "pool_closed",
            sqlx::Error::Io(_) => "io",
            sqlx::Error::Tls(_) => "tls",
            sqlx::Error::Protocol(_) => "protocol",
            sqlx::Error::RowNotFound => "row_not_found",
            sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => "decode",
            sqlx::Error::Encode(_) => "encode",
            sqlx::Error::Configuration(_) => "configuration",
            sqlx::Error::WorkerCrashed => "worker_crashed",
            // `sqlx::Error` is non-exhaustive; a new kind is named generically.
            _ => "sqlx",
        })
    }
}

impl StoreError {
    /// Content-free telemetry classification (SQLSTATE or driver kind for a
    /// database error). The underlying message can quote private stored data.
    pub fn error_type(&self) -> impl fmt::Display + '_ {
        ErrorType::of_store(self)
    }
}

impl fmt::Display for ErrorType<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::{Condition, ErrorType, SqlStateClass};
    use crate::error::StoreError;

    #[test]
    fn error_types_are_codes_and_kinds_never_messages() {
        assert_eq!(
            ErrorType::of(&sqlx::Error::PoolTimedOut).to_string(),
            "pool_timed_out"
        );
        assert_eq!(
            ErrorType::of(&sqlx::Error::RowNotFound).to_string(),
            "row_not_found"
        );
        let store = StoreError::Invariant("a message");
        assert_eq!(ErrorType::of_store(&store).to_string(), "store");
        let timed_out = StoreError::TimedOut(sqlx::Error::PoolClosed);
        assert_eq!(ErrorType::of_store(&timed_out).to_string(), "pool_closed");
    }

    #[test]
    fn classes_come_from_the_first_two_characters() {
        for (code, class) in [
            ("22P02", SqlStateClass::Statement),
            ("42883", SqlStateClass::Statement),
            ("P0001", SqlStateClass::Statement),
            ("08006", SqlStateClass::Connection),
            ("25P02", SqlStateClass::TransactionState),
            ("53200", SqlStateClass::Resources),
            ("57014", SqlStateClass::Operator),
            ("40001", SqlStateClass::Other),
            ("", SqlStateClass::Other),
        ] {
            assert_eq!(SqlStateClass::of(code), class, "{code}");
        }
    }

    #[test]
    fn conditions_tell_load_and_time_from_bugs() {
        for (code, condition) in [
            ("53300", Condition::Overloaded),
            ("57014", Condition::TimedOut),
            ("25P03", Condition::TimedOut),
            ("08006", Condition::Unavailable),
            ("57P01", Condition::Unavailable),
            ("57P03", Condition::Unavailable),
            ("53200", Condition::Failed),
            ("42P01", Condition::Failed),
            ("XX000", Condition::Failed),
        ] {
            assert_eq!(Condition::of_code(code), condition, "{code}");
        }
        assert_eq!(
            Condition::of(&sqlx::Error::PoolTimedOut),
            Condition::Overloaded
        );
        assert_eq!(
            Condition::of(&sqlx::Error::PoolClosed),
            Condition::Unavailable
        );
        assert_eq!(Condition::of(&sqlx::Error::RowNotFound), Condition::Failed);
    }
}
