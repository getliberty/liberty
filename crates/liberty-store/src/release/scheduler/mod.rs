//! Background scheduled-release publisher loop (`run_release_scheduler` and
//! `run_release_scheduler_once`, M5 Task R2).
//!
//! - `claim`: multi-node `FOR UPDATE OF rs SKIP LOCKED` due-row claiming.
//! - `port`: [`ScheduledPublishAuthorizer`], [`PublishAuthorization`],
//!   [`AllowAllScheduledPublish`], and [`ReleaseSchedulerReport`].
//! - `worker`: bounded claim-and-publish tick and background polling loop.
//! - `failure`: atomic terminal failure handling (`error.message` +
//!   `ScheduleOp::Park` in one commit transaction).
//! - `txn_id`: the idempotent transaction ids of both.

mod claim;
mod failure;
mod port;
mod txn_id;
mod worker;

pub use port::{
    AllowAllScheduledPublish, PublishAuthorization, ReleaseSchedulerReport,
    ScheduledPublishAuthorizer,
};
pub use worker::{run_release_scheduler, run_release_scheduler_once};
