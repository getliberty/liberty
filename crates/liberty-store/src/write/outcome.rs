//! What a commit that succeeded hands back: the planned transaction's
//! results, borrowed from the plan (no per-result copy of a document).

use liberty_core::TransactionId;
use liberty_mutate::{MutationResult, TxnPlan};

/// A commit that succeeded.
#[derive(Debug)]
pub enum CommitOutcome {
    /// Written and durable; sequencing follows asynchronously.
    Committed(CommitReceipt),
    /// Planned and validated, nothing written (`dryRun`).
    DryRun(CommitReceipt),
}

impl CommitOutcome {
    /// The receipt, whichever way the commit ran.
    pub fn receipt(&self) -> &CommitReceipt {
        match self {
            Self::Committed(receipt) | Self::DryRun(receipt) => receipt,
        }
    }
}

/// The transaction id and the per-document results of one commit.
#[derive(Debug)]
pub struct CommitReceipt {
    txn: TransactionId,
    plan: TxnPlan<'static>,
}

impl CommitReceipt {
    pub(crate) fn new(txn: TransactionId, plan: TxnPlan<'static>) -> Self {
        Self { txn, plan }
    }

    /// The transaction id (`transactionId` of the response).
    pub fn txn(&self) -> &TransactionId {
        &self.txn
    }

    /// One result per affected document per mutation, in request order
    /// (`results[]`; `document` serves `returnDocuments`).
    pub fn results(&self) -> impl ExactSizeIterator<Item = MutationResult<'_>> {
        self.plan.results()
    }
}
