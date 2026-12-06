//! The write step (W) of a commit: one autocommit `commit_txn` statement
//! on the write pool (READ COMMITTED, `lock_timeout` from
//! `WriteLimits::commit_lock_timeout`), and the C2 lookup after a
//! timeout (a lost connection is settled by `outcome`).

use liberty_core::TransactionId;
use sqlx::PgExecutor;

use super::writer::Writer;
use crate::error::StoreError;
use crate::pool::Statement;
use crate::write::commit::budget::CommitBytes;
use crate::write::commit::read::{ReadSet, read};
use crate::write::plan::CommitArgs;
use crate::write::{Author, CommitPool};

impl Writer {
    /// Commits `args` as transaction `txn` of dataset `ds` on `executor` (the
    /// connection whose backend the caller recorded): one round trip.
    /// `commit_txn` takes the family of every written id shared; an actions
    /// request also takes its families exclusively and re-checks their
    /// members (`args.families`, empty for mutations).
    pub(super) async fn call_commit_txn<'c>(
        &self,
        executor: impl PgExecutor<'c>,
        ds: i32,
        txn: &TransactionId,
        author: &Author,
        args: &CommitArgs,
    ) -> Result<(), sqlx::Error> {
        let query = sqlx::query_scalar!(
            r#"SELECT liberty_write.commit_txn($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                                            $13, $14, $15, $16) AS "hint!""#,
            ds,
            txn.as_str(),
            args.at,
            author.as_str(),
            &args.families.bases,
            &args.families.ids,
            &args.families.revs,
            &args.ops as &[&str],
            &args.ids,
            &args.expected,
            &args.created,
            &args.types,
            &args.bodies,
            &args.idx,
            &args.mutations,
            &args.effects,
        )
        .fetch_one(executor);
        // The function returns a single hint, independent of the number of
        // documents written. Preserve the SQLx error for the settlement path.
        self.commit_statements
            .observe_with_rows(Statement::CommitTxn, query, |_| 1)
            .await
            .map(drop)
    }
}

/// Whether dataset `ds` holds transaction `txn`, read in a fresh
/// statement (C2, after a timeout).
pub(crate) async fn txn_exists(
    pool: &CommitPool,
    ds: i32,
    txn: &TransactionId,
) -> Result<bool, StoreError> {
    // No document is read, so nothing is charged.
    let mut budget = CommitBytes::new(0);
    Ok(pool
        .run(async |conn| {
            read(
                &mut *conn,
                ds,
                Some(txn.as_str()),
                ReadSet::NONE,
                &mut budget,
            )
            .await
        })
        .await?
        .txn_exists)
}
