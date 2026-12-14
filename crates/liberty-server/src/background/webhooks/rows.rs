//! One enqueue pass's messages, in log order: a message per (hook,
//! document) a transaction fires, failed when its body could not be built
//! (`evaluate`), and one failed message per (hook, transaction) for a hook
//! that does not open (`profiles::unopened`). Inserted in one statement at
//! the end of the pass (`CursorLock::enqueue`).

use std::sync::Arc;

use liberty_core::{DocumentId, TransactionId, WebhookId};
use liberty_manage::webhook::{HookProfile, Operation};
use liberty_store::{ChangedTxn, NewMessage};

use super::evaluate::Fired;

/// The owned text of one pass's messages, in log order.
#[derive(Default)]
pub(super) struct Rows {
    rows: Vec<Row>,
}

struct Row {
    id: String,
    webhook: WebhookId,
    document: String,
    transaction: TransactionId,
    micros: i64,
    operation: &'static str,
    payload: String,
    failed: bool,
}

impl Rows {
    /// A message for each of `fired` (of `hooks`) by `entry`.
    pub(super) fn fired(
        &mut self,
        fired: &[Fired],
        hooks: &[Arc<HookProfile>],
        entry: &ChangedTxn,
    ) {
        for fired in fired {
            let webhook = &hooks[fired.hook].id;
            let payload = match &fired.payload {
                Ok(payload) => Some(payload.clone()),
                Err(reason) => {
                    tracing::warn!(
                        %webhook,
                        transaction = %entry.txn,
                        %reason,
                        "a webhook body could not be built; its message is recorded as failed"
                    );
                    None
                }
            };
            let (document, operation) = (fired.document.to_string(), fired.operation);
            self.push(webhook, entry, (document, operation), payload);
        }
    }

    /// The failed message of `hook`, which does not open, for `entry`,
    /// against its first change.
    pub(super) fn unopened(
        &mut self,
        hook: &WebhookId,
        entry: &ChangedTxn,
        first: (&DocumentId, Operation),
    ) {
        self.push(hook, entry, (first.0.to_string(), first.1), None);
    }

    /// A message of `webhook` for `entry`'s change of `document`; failed
    /// without a `payload`.
    fn push(
        &mut self,
        webhook: &WebhookId,
        entry: &ChangedTxn,
        (document, operation): (String, Operation),
        payload: Option<String>,
    ) {
        // A failed message keeps no body.
        let (payload, failed) = match payload {
            Some(payload) => (payload, false),
            None => (String::new(), true),
        };
        self.rows.push(Row {
            id: uuid::Uuid::now_v7().to_string(),
            webhook: webhook.clone(),
            document,
            transaction: entry.txn.clone(),
            micros: entry.committed_at.micros(),
            operation: operation.as_str(),
            payload,
            failed,
        });
    }

    pub(super) fn messages(&self) -> Vec<NewMessage<'_>> {
        self.rows
            .iter()
            .map(|row| NewMessage {
                id: &row.id,
                webhook: &row.webhook,
                document: &row.document,
                transaction: &row.transaction,
                transaction_micros: row.micros,
                operation: row.operation,
                payload: &row.payload,
                failed: row.failed,
            })
            .collect()
    }
}
