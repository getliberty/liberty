//! Why a delivery pass fails, and how it goes on past a failure.

use liberty_core::ClockError;
use liberty_store::StoreError;
use tokio::task::JoinError;

use super::super::WorkerKind;

/// Why a pass failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DeliveryError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Clock(#[from] ClockError),
    #[error("a webhook attempt task failed: {0}")]
    Task(#[from] JoinError),
}

/// The failures of one pass: the first ends it once its work is done, any
/// later one is logged here.
#[derive(Default)]
pub(super) struct Failures {
    pub(super) first: Option<DeliveryError>,
}

impl Failures {
    pub(super) fn push(&mut self, error: DeliveryError) {
        if self.first.is_some() {
            tracing::error!(
                liberty.worker = %WorkerKind::WEBHOOK_DELIVERY,
                %error,
                "a webhook message could not be prepared or its attempt recorded"
            );
        } else {
            self.first = Some(error);
        }
    }

    pub(super) fn joined(&mut self, ended: Result<Result<(), DeliveryError>, JoinError>) {
        if let Err(error) = ended.map_err(DeliveryError::from).flatten() {
            self.push(error);
        }
    }
}
