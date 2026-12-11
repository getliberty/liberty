//! Cached time series for instance or project administrators. The Console supplies only
//! typed selections. The adapter owns queries, credentials and background I/O.
//! Human review: authorization and isolation of instance-wide telemetry.

use liberty_core::ProjectId;
use liberty_store::ManageCatalog;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{Call, ManageTx, ReadCommand};

/// A fixed, rolling time range for one bounded history query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HistoryWindow {
    /// Last hour.
    Hour,
    /// Last 24 hours.
    Day,
    /// Last seven days.
    Week,
    /// Last 30 days.
    Month,
}

impl HistoryWindow {
    /// Length of the rolling window, in seconds.
    pub const fn seconds(self) -> u32 {
        let hours = match self {
            Self::Hour => 1,
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Month => 30 * 24,
        };
        hours * 3600
    }

    /// Distance between samples. Each window has at most 168 intervals.
    pub const fn step_seconds(self) -> u32 {
        let minutes = match self {
            Self::Hour => 1,
            Self::Day => 15,
            Self::Week => 60,
            Self::Month => 6 * 60,
        };
        minutes * 60
    }
}

/// A server-defined series. Arbitrary query text is never accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HistoryMetric {
    /// Host CPU utilization.
    HostCpu,
    /// Host memory utilization.
    HostMemory,
    /// Primary connection pool utilization.
    PrimaryPool,
    /// Write commit connection pool utilization.
    CommitPool,
    /// Request traffic.
    Requests,
    /// Request errors.
    Errors,
    /// Request latency.
    Latency,
    /// Connection pool wait time.
    PoolWait,
    /// Failed webhook deliveries.
    WebhookFailures,
}

/// Select one instance-wide series for the Console dashboard.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricsHistory {
    /// Rolling range and resolution.
    pub window: HistoryWindow,
    /// Series to display.
    pub metric: HistoryMetric,
}

/// A project-scoped counter or histogram, never a host or pool metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum UsageMetric {
    /// Requests per second.
    Requests,
    /// Server errors per second.
    Errors,
    /// 95th percentile latency in seconds.
    Latency,
    /// GROQ evaluation steps per second.
    QuerySteps,
    /// Outgoing API response body bytes per second.
    ResponseBytes,
}

/// One fixed project series, aggregated across its admitted datasets.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectUsage {
    /// The project the caller administers.
    pub project: ProjectId,
    /// Rolling range and resolution.
    pub window: HistoryWindow,
    /// Series to display.
    pub metric: UsageMetric,
    /// Compare against the immediately preceding window.
    #[serde(default)]
    pub previous: bool,
}

/// Availability of a history series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HistoryStatus {
    /// No history adapter is configured.
    Disabled,
    /// Background retrieval is in progress.
    Pending,
    /// Retrieval succeeded. An empty series has no observations.
    Ready,
    /// Retrieval failed.
    Unavailable,
}

/// One observation or explicit gap.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct HistoryPoint {
    /// Unix time in seconds.
    pub at: i64,
    /// Observed value, or null when the sample is missing.
    pub value: Option<f64>,
}

/// Availability and observations for one series.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryResult {
    /// Whether the series can be displayed.
    pub status: HistoryStatus,
    /// Observations ordered by ascending timestamp.
    pub points: Vec<HistoryPoint>,
    /// Requested spacing in seconds.
    pub step_seconds: u32,
}

/// A nonblocking lookup. Adapters may enqueue a cache fill but must never
/// perform network I/O or wait for a fetch on the management transaction.
pub trait MetricsHistoryReader: Send + Sync {
    /// Look up the selected series in the local cache.
    fn history(&self, window: HistoryWindow, metric: HistoryMetric) -> HistoryResult;

    /// Look up a project after authorization. Never include a sample whose
    /// lookback reaches before project creation (Unix seconds).
    fn project_history(&self, usage: ProjectUsage, created_at: i64) -> HistoryResult;
}

impl HistoryWindow {
    fn disabled(self) -> HistoryResult {
        HistoryResult {
            status: HistoryStatus::Disabled,
            points: Vec::new(),
            step_seconds: self.step_seconds(),
        }
    }
}

impl ReadCommand for ProjectUsage {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let project = ManageCatalog::project(tx.conn(), call.scope(), &self.project).await?;
        let created_at = project.created_at.unix_timestamp();
        crate::projects::Summary::scoped(call, project)?;
        Ok(match call.metrics_history() {
            Some(reader) => reader.project_history(self, created_at),
            None => self.window.disabled(),
        })
    }
}

impl ReadCommand for MetricsHistory {
    fn read(
        self,
        call: &Call<'_>,
        _tx: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        std::future::ready(Ok(match call.metrics_history() {
            Some(reader) => reader.history(self.window, self.metric),
            None => self.window.disabled(),
        }))
    }
}
