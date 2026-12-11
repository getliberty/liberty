//! Instance administration: the audit log (`audit.*`; task MP1),
//! local account changes (`user.*`), key-encryption keys (`key.*`) and the
//! first administrator (`admin.bootstrap`).
//! - `activation`: the shape of `key.init` and `key.rotate`.
//! - `activity`: instance-only management activity summaries.
//! - `bootstrap`: the first instance and organization administrator.
//! - `job`: one batch the service runs as the instance itself.
//! - `key_init`: the first active key (`key.init`) and the start-up check
//!   of every front end with a key file.
//! - `keys`: the key-encryption key registry.
//! - `prune`: retention pruning of the audit log.
//! - `rewrap`: one batch of the key re-wrap job.
//! - `directory`: searchable human account profiles.

mod activation;
mod activity;
mod bootstrap;
mod directory;
mod job;
mod key_init;
mod keys;
mod metrics;
mod prune;
mod rewrap;

pub use activity::{AuditList, AuditSummary};
pub use bootstrap::{AdminBootstrap, Bootstrapped};
pub use directory::{
    AdminIssued, CancelAdminInvite, InviteAdmin, RenameUser, UserList, UserSummary,
};
pub use key_init::{KeyInit, Registered};
pub use keys::{KeyList, KeyRetire, KeyRotate, KeySummary, Rotated};
pub use metrics::history::{
    HistoryMetric, HistoryPoint, HistoryResult, HistoryStatus, HistoryWindow, MetricsHistory,
    MetricsHistoryReader, ProjectUsage, UsageMetric,
};
pub use metrics::{
    BackupReport, BackupState, HostMetrics, MemoryPressure, Metrics, MetricsReader, PoolMetrics,
    PoolUsage, ProcessMetrics, ProcessRuntimeSample, QueryCacheMetrics, QueueHealthMetrics,
    RealtimeMetrics, RuntimeMetricsSnapshot,
};
pub use prune::{AuditPrune, Pruned};
pub use rewrap::{KeyRewrap, Rewrapped, Skipped};

use std::future::{Future, ready};

use futures_util::future::BoxFuture;
use liberty_core::UserId;
use liberty_store::{HumanAdminGrant, ManageCatalog};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::service::{Removal, Removing, Shaped};
use crate::{
    Applied, Call, Change, Error, Fields, Handler, ManageTx, Missing, Result, RowIdentity, Subject,
};

/// Give an existing active human account instance standing.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantAdmin {
    /// Local account id.
    pub user: UserId,
}

/// Remove a human account's instance standing without deleting the account.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RevokeAdmin {
    /// Local account id.
    pub user: UserId,
}

fn standing(enabled: bool) -> Fields {
    Fields::new().with("instanceAdmin", &enabled)
}

impl Handler for GrantAdmin {
    fn subject(&self) -> Subject {
        Subject::User(self.user.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(standing(false), standing(true)))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            let grant =
                ManageCatalog::grant_user_admin(tx.conn(), call.scope(), &self.user, call.actor_id)
                    .await?;
            let change = match grant {
                HumanAdminGrant::NoActiveUser => {
                    return Err(Error::NotFound(Missing::ActiveUser));
                }
                HumanAdminGrant::Granted => self.plan()?,
                HumanAdminGrant::Existing => Change::updated(standing(true), standing(true)),
            };
            Ok(Applied { output: (), change })
        })
    }
}

/// A removal of the user's grant, confirmed against when it was given; a
/// dry run checks the grant is there.
impl Removal for RevokeAdmin {
    type Locked = i64;
    type Held = ();
    const MISSING: Error = Error::NotFound(Missing::InstanceAdminGrant);

    fn removes(&self) -> Subject {
        Subject::User(self.user.clone())
    }

    fn removed(&self, _held: Option<&()>) -> Change {
        Change::updated(standing(true), standing(false))
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<i64>> {
        Ok(ManageCatalog::lock_user_admin(tx.conn(), call.scope(), &self.user).await?)
    }

    fn created_at(granted_at: &i64) -> i64 {
        *granted_at
    }

    fn check(
        &self,
        _call: &Call<'_>,
        _tx: &mut ManageTx,
        _granted_at: &i64,
    ) -> impl Future<Output = Result<()>> + Send {
        ready(Ok(()))
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        Ok(ManageCatalog::revoke_user_admin(tx.conn(), call.scope(), &self.user).await?)
    }
}

impl Shaped for RevokeAdmin {
    type Shape = Removing;
}

/// Sign this human out of all local sessions without changing their grants.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RevokeSessions {
    /// Local account id.
    pub user: UserId,
}

fn session_count(count: u64) -> Fields {
    Fields::new().with("unrevokedSessions", &count)
}

impl Handler for RevokeSessions {
    fn subject(&self) -> Subject {
        Subject::User(self.user.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(Fields::new(), session_count(0)))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            ManageCatalog::lock_session_owner(tx.conn(), call.scope(), &self.user)
                .await?
                .map(RowIdentity::created_at)
                .ok_or(Error::NotFound(Missing::User))
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<u64>>> {
        Box::pin(async move {
            let count =
                ManageCatalog::revoke_user_sessions(tx.conn(), call.scope(), &self.user).await?;
            Ok(Applied {
                output: count,
                change: Change::updated(session_count(count), session_count(0)),
            })
        })
    }
}
