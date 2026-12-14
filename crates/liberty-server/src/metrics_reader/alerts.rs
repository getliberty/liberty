//! One instance-wide monitor on the designated Console replica. Reuse the
//! dashboard's cached observations and its bounded, coalesced Prometheus reads.
//! No request identifiers, destinations or service errors enter the message.

use std::time::Duration;

use liberty_core::ManagementLimits;
use liberty_manage::instance::{
    BackupState, HistoryMetric, HistoryResult, HistoryStatus, HistoryWindow, MetricsHistoryReader,
    MetricsReader,
};
use liberty_manage::invites::Delivery;
use tokio::time::{Instant, MissedTickBehavior};

use super::{HistoryReader, SystemMetricsReader, promql};

#[cfg(test)]
mod tests;

const RETRY_AFTER: Duration = Duration::from_mins(5);

#[derive(Clone, Copy, Debug)]
enum Incident {
    BackupFailed,
    BackupUnavailable,
    WebhookFailures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transition {
    Opened,
    Resolved,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Alert {
    incident: Incident,
    transition: Transition,
}

impl Alert {
    pub(crate) const fn title(self) -> &'static str {
        match (self.incident, self.transition) {
            (Incident::BackupFailed, Transition::Opened) => "Backup failed",
            (Incident::BackupFailed, Transition::Resolved) => "Backup completed",
            (Incident::BackupUnavailable, Transition::Opened) => "Backup status unavailable",
            (Incident::BackupUnavailable, Transition::Resolved) => "Backup status available",
            (Incident::WebhookFailures, Transition::Opened) => "Recurring webhook failures",
            (Incident::WebhookFailures, Transition::Resolved) => "Webhook failure rate cleared",
        }
    }

    pub(crate) const fn summary(self) -> &'static str {
        match (self.incident, self.transition) {
            (Incident::BackupFailed, Transition::Opened) => {
                "The backup job reported a failure. Check its log and confirm the last usable recovery point."
            }
            (Incident::BackupFailed, Transition::Resolved) => {
                "The job reported a completed backup. Verify restoration separately."
            }
            (Incident::BackupUnavailable, Transition::Opened) => {
                "The Console could not read a valid backup report. Check the status file, its permissions and the job scheduler."
            }
            (Incident::BackupUnavailable, Transition::Resolved) => {
                "The report is readable again. Check the latest job outcome on the dashboard."
            }
            (Incident::WebhookFailures, Transition::Opened) => {
                "Webhook deliveries failed or were canceled in consecutive monitoring windows. Check delivery logs for affected destinations."
            }
            (Incident::WebhookFailures, Transition::Resolved) => {
                "The monitored failure rate returned to zero. Check any unresolved deliveries before retrying them."
            }
        }
    }
}

impl Incident {
    /// None means unknown. A running attempt cannot clear a failed backup.
    fn observe(
        self,
        backup: Option<BackupState>,
        history: Option<&HistoryReader>,
    ) -> Option<Transition> {
        match self {
            Self::BackupFailed => match backup? {
                BackupState::Failed => Some(Transition::Opened),
                BackupState::Completed => Some(Transition::Resolved),
                BackupState::Running | BackupState::Unavailable => None,
            },
            Self::BackupUnavailable => match backup? {
                BackupState::Unavailable => Some(Transition::Opened),
                _ => Some(Transition::Resolved),
            },
            Self::WebhookFailures => {
                webhooks(&history?.history(HistoryWindow::Hour, HistoryMetric::WebhookFailures))
            }
        }
    }
}

/// Adjacent rate observations share most of their lookback. Require a
/// contiguous run with matching outcomes spanning two disjoint windows.
/// The history decoder inserts explicit gaps on a fixed grid.
fn webhooks(report: &HistoryResult) -> Option<Transition> {
    if report.status != HistoryStatus::Ready {
        return None;
    }
    let newest = report.points.last()?;
    let span = promql::lookback(report.step_seconds);
    let transition = match newest.value? {
        value if value > 0.0 => Transition::Opened,
        0.0 => Transition::Resolved,
        _ => return None,
    };
    for point in report.points.iter().rev() {
        let value = point.value?;
        if value < 0.0 || (value > 0.0) != (transition == Transition::Opened) {
            return None;
        }
        if newest.at.abs_diff(point.at) >= span {
            return Some(transition);
        }
    }
    None
}

/// O(1) state per incident, reset on restart. Only acknowledged handoffs
/// change the delivered state. Never queue obsolete notifications.
struct Watch {
    incident: Incident,
    delivered: Transition,
    retry_at: Option<Instant>,
}

impl Watch {
    const fn new(incident: Incident) -> Self {
        Self {
            incident,
            delivered: Transition::Resolved,
            retry_at: None,
        }
    }

    async fn update(
        &mut self,
        observed: Option<Transition>,
        now: Instant,
        notify: &impl AsyncFn(Alert) -> Delivery,
    ) {
        let Some(transition) = observed else { return };
        if transition == self.delivered {
            self.retry_at = None;
            return;
        }
        if self.retry_at.is_some_and(|deadline| now < deadline) {
            return;
        }
        let alert = Alert {
            incident: self.incident,
            transition,
        };
        match notify(alert).await {
            Delivery::Sent => {
                self.delivered = transition;
                self.retry_at = None;
                tracing::info!(?alert, "operator notification accepted");
            }
            Delivery::Failed => {
                self.retry_at = Some(now + RETRY_AFTER);
                tracing::warn!(?alert, "operator notification unconfirmed");
            }
        }
    }
}

/// The listener owns this future. Sends run serially under the shared SMTP
/// deadline, with no background queue or catch-up burst after a stall.
pub(crate) async fn monitor(
    metrics: &SystemMetricsReader,
    history: Option<&HistoryReader>,
    notify: impl AsyncFn(Alert) -> Delivery,
) -> ! {
    let mut watches = [
        Incident::BackupFailed,
        Incident::BackupUnavailable,
        Incident::WebhookFailures,
    ]
    .map(Watch::new);
    let mut timer = tokio::time::interval(ManagementLimits::BACKUP_REPORT_INTERVAL);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let backup = metrics.backup().map(|report| report.state);
        for watch in &mut watches {
            let observed = watch.incident.observe(backup, history);
            watch.update(observed, Instant::now(), &notify).await;
        }
    }
}
