//! The typed statement catalog ([`Statement`]), statement outcomes
//! ([`StatementOutcome`]), and observed statement events ([`StatementEvent`]).
//!
//! Every named statement in `liberty-store` is a single row of `statements!`,
//! pairing a [`DbOperation`] with a fixed `'static` `db.query.summary`. No SQL
//! text or bind value ever enters this module.

use std::time::Duration;

use super::operation::DbOperation;
use crate::error::StoreError;

/// Declares [`Statement`] from its rows: `Name = (Operation, "summary");`.
macro_rules! statements {
    ($( $(#[doc = $doc:literal])* $name:ident = ($operation:ident, $summary:literal); )+) => {
        /// A statement the store names: the catalog, one row per statement.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Statement {
            $( $(#[doc = $doc])* $name, )+
        }

        impl Statement {
            /// The statement's SQL verb.
            pub(crate) const fn operation(self) -> DbOperation {
                match self {
                    $(Self::$name => DbOperation::$operation,)+
                }
            }

            /// Its `db.query.summary`: `{operation} {target}`.
            pub(crate) const fn summary(self) -> &'static str {
                match self {
                    $(Self::$name => $summary,)+
                }
            }
        }

        #[cfg(test)]
        impl Statement {
            /// Every row, in table order.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$name),+];
        }
    };
}

statements! {
    /// A read snapshot's opening batch (`BEGIN … READ ONLY` and its bounds,
    /// plus an evaluation's pushdown savepoint), with the connection checkout.
    SnapshotBegin = (Begin, "BEGIN snapshot");
    /// A `'static` transaction's `BEGIN`, with the connection checkout.
    TransactionBegin = (Begin, "BEGIN");
    /// The dataset of a scope, read in a snapshot or direct lookup.
    ResolveDataset = (Select, "SELECT live_datasets");
    /// Whether a collaboration store is live, read in a snapshot.
    VerifyCollaborationStore = (Select, "SELECT collaboration_stores");
    /// A scan's rows in one statement.
    ScanRows = (Select, "SELECT documents");
    /// A scan's cursor.
    ScanDeclare = (Declare, "DECLARE documents");
    /// One page of a scan's cursor.
    ScanFetch = (Fetch, "FETCH documents");
    /// Documents by id (`->`, `DocumentSource::get`).
    LookupRows = (Select, "SELECT documents by id");
    /// Documents by id (`/data/doc` single-statement fetch).
    FetchDocuments = (Select, "SELECT documents fetch");
    /// One keyset page of a dataset export, read in its snapshot.
    ExportPage = (Select, "SELECT documents export");
    /// The end of an export's snapshot, after its last page.
    ExportEnd = (Commit, "COMMIT export");
    /// PostgreSQL's plan of a scan (`explain=true`).
    ScanExplain = (Explain, "EXPLAIN documents");
    /// Undoing a failed pushed statement.
    SavepointRestore = (Rollback, "ROLLBACK TO SAVEPOINT");
    /// The one write statement per commit attempt, excluding checkout and settlement.
    CommitTxn = (Select, "SELECT liberty_write.commit_txn");
    /// The stored rows a commit guards a selection with.
    StoredRows = (Select, "SELECT documents stored");
    /// The projected `system.group` documents of a project.
    SystemGroups = (Select, "SELECT roles system_groups");
}

/// How a statement ended (`error.type` when it did not succeed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementOutcome {
    /// The database answered it (a domain answer such as "no such
    /// dataset" included).
    Succeeded,
    /// It failed in the database, the connection or the pool.
    Failed,
    /// Its future or stream was dropped before it ended.
    Cancelled,
}

impl StatementOutcome {
    /// Closed `error.type` value when the statement did not succeed (`None` on
    /// success).
    pub const fn error_type(self) -> Option<&'static str> {
        match self {
            Self::Succeeded => None,
            Self::Failed => Some("database"),
            Self::Cancelled => Some("cancelled"),
        }
    }

    /// The outcome of a statement that returned `result`.
    pub(crate) fn of_sqlx<T>(result: &Result<T, sqlx::Error>) -> Self {
        if result.is_ok() {
            Self::Succeeded
        } else {
            Self::Failed
        }
    }

    /// The outcome of a statement whose caller returned `result`: only a
    /// database error ([`StoreError::from`] a `sqlx::Error`) is a failed
    /// statement; any other error was decided after it answered.
    pub(crate) fn of_store<T>(result: &Result<T, StoreError>) -> Self {
        let failed = matches!(
            result,
            Err(StoreError::Overloaded(_)
                | StoreError::TimedOut(_)
                | StoreError::Unavailable(_)
                | StoreError::Database(_))
        );
        if failed {
            Self::Failed
        } else {
            Self::Succeeded
        }
    }
}

/// One statement as the store observed it ([`PoolObserver::on_statement`]):
/// every field a closed value or a duration, never SQL text.
///
/// [`PoolObserver::on_statement`]: super::PoolObserver::on_statement
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StatementEvent<'a> {
    /// The pool it ran on (`db.client.connection.pool.name`).
    pub pool: &'static str,
    /// The configured database name (`db.namespace`), when known.
    pub namespace: Option<&'a str>,
    /// Its SQL verb (`db.operation.name`).
    pub operation: DbOperation,
    /// Its catalog summary (`db.query.summary`): a `'static` catalog row,
    /// or the operation alone for a statement the catalog does not name.
    pub summary: &'static str,
    /// From sending it to its last row (a checkout included only where
    /// its [`Statement`] row says so).
    pub duration: Duration,
    /// Rows returned by the statement when known (for local benchmark gates;
    /// never exported as a telemetry attribute).
    pub rows: Option<u64>,
    /// How it ended.
    pub outcome: StatementOutcome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_summaries_start_with_their_operation() {
        for statement in Statement::ALL {
            let summary = statement.summary();
            assert!(
                summary.starts_with(statement.operation().as_str()),
                "{statement:?}: {summary}"
            );
            assert!(summary.is_ascii() && !summary.contains('$'), "{summary}");
        }
    }

    #[test]
    fn only_database_errors_fail_a_statement() {
        let failed: Result<(), StoreError> = Err(StoreError::Database(sqlx::Error::RowNotFound));
        let answered: Result<(), StoreError> = Err(StoreError::ProjectNotFound);
        assert_eq!(
            StatementOutcome::of_store(&failed),
            StatementOutcome::Failed
        );
        assert_eq!(
            StatementOutcome::of_store(&answered),
            StatementOutcome::Succeeded
        );
        assert_eq!(
            StatementOutcome::of_sqlx::<()>(&Err(sqlx::Error::PoolTimedOut)),
            StatementOutcome::Failed
        );
    }
}
