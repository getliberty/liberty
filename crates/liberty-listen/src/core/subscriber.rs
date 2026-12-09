//! One subscription's bounded live queue and its single-use terminal
//! channel. Read the terminal reason only after draining all deliveries.

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{mpsc, oneshot};

use super::delivery::{Delivery, DeliveryBatch, SubBudget};
use crate::error::{CutOff, End, InterruptReason};
use crate::spec::ListenerSpec;

#[derive(Debug)]
pub(crate) struct Subscriber {
    pub(super) spec: ListenerSpec,
    tx: mpsc::Sender<Delivery>,
    budget: SubBudget,
    end: oneshot::Sender<End>,
}

pub(crate) struct Live {
    pub(crate) queue: mpsc::Receiver<Delivery>,
    end: oneshot::Receiver<End>,
}

impl Subscriber {
    pub(crate) fn channel(spec: ListenerSpec, budget: SubBudget, capacity: usize) -> (Self, Live) {
        let (tx, queue) = mpsc::channel(capacity);
        let (finish, end) = oneshot::channel();
        let subscriber = Self {
            spec,
            tx,
            budget,
            end: finish,
        };
        (subscriber, Live { queue, end })
    }

    /// Take the byte share before queueing. A closed channel means
    /// the reader already left and needs no terminal reason.
    pub(super) fn queue(&self, batch: &mut DeliveryBatch<'_>) -> Result<(), Option<End>> {
        let delivery = batch
            .take(self.spec.shape, &self.budget)
            .map_err(|cut| Some(End::Lagged(cut)))?;
        match self.tx.try_send(delivery) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(Some(End::Lagged(CutOff::QueueFull))),
            Err(TrySendError::Closed(_)) => Err(None),
        }
    }

    /// Consume the only terminal sender before dropping the queue sender.
    /// A reader cancelling at this point no longer needs its reason.
    pub(super) fn finish(self, reason: End) {
        if self.end.send(reason).is_err() {
            tracing::trace!("the listener left before receiving its terminal reason");
        }
    }
}

impl Live {
    /// Normal shutdown publishes before closing the queue. If the task
    /// dies, the queue can close just before or after its terminal sender
    /// drops. Both outcomes tell the client to resume.
    pub(crate) fn terminal_reason(&mut self) -> End {
        match self.end.try_recv() {
            Ok(reason) => reason,
            Err(TryRecvError::Empty | TryRecvError::Closed) => {
                End::Interrupted(InterruptReason::TailerStopped)
            }
        }
    }
}
