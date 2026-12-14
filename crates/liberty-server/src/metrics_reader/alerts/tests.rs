//! Incident boundaries, missing data and SMTP acknowledgment.

use super::*;
use liberty_manage::instance::HistoryPoint;

#[test]
fn a_new_attempt_is_not_a_completed_backup() {
    let failures = Incident::BackupFailed;
    let reports = Incident::BackupUnavailable;
    let verify = |state, failed, unavailable| {
        assert_eq!(failures.observe(state, None), failed);
        assert_eq!(reports.observe(state, None), unavailable);
    };
    let open = Some(Transition::Opened);
    let clear = Some(Transition::Resolved);
    verify(None, None, None);
    verify(Some(BackupState::Failed), open, clear);
    verify(Some(BackupState::Running), None, clear);
    verify(Some(BackupState::Unavailable), None, open);
    verify(Some(BackupState::Completed), clear, clear);
}

#[test]
fn repeated_lookbacks_must_not_count_one_failure_twice() {
    let step = HistoryWindow::Hour.step_seconds();
    let span = promql::lookback(step);
    let mut report = HistoryResult {
        status: HistoryStatus::Ready,
        step_seconds: step,
        points: (0..span)
            .step_by(step as usize)
            .map(|at| HistoryPoint {
                at: i64::try_from(at).unwrap(),
                value: Some(0.25),
            })
            .collect(),
    };
    assert_eq!(webhooks(&report), None);
    report.points.push(HistoryPoint {
        at: i64::try_from(span).unwrap(),
        value: Some(0.25),
    });
    assert_eq!(webhooks(&report), Some(Transition::Opened));
    report.points[0].value = Some(0.0);
    assert_eq!(webhooks(&report), None);
    for point in &mut report.points {
        point.value = Some(0.0);
    }
    assert_eq!(webhooks(&report), Some(Transition::Resolved));
    report.status = HistoryStatus::Unavailable;
    assert_eq!(webhooks(&report), None);
    report.status = HistoryStatus::Ready;
    report.points[1].value = None;
    assert_eq!(webhooks(&report), None);
}

#[tokio::test]
async fn notify_once_per_transition_retry_only_while_confirmed() {
    let mut watch = Watch::new(Incident::WebhookFailures);
    let open = Some(Transition::Opened);
    let clear = Some(Transition::Resolved);
    let now = Instant::now();
    let unexpected = async |_: Alert| panic!("unexpected notification");
    let accept = async |_: Alert| Delivery::Sent;
    watch.update(clear, now, &unexpected).await;
    watch
        .update(open, now, &async |_: Alert| Delivery::Failed)
        .await;
    watch.update(open, now, &unexpected).await;
    let later = now + RETRY_AFTER;
    watch.update(None, later, &unexpected).await;
    watch.update(open, later, &accept).await;
    assert_eq!(watch.delivered, Transition::Opened);
    watch.update(open, later, &unexpected).await;
    watch.update(None, later, &unexpected).await;
    watch.update(clear, later, &accept).await;
    assert_eq!(watch.delivered, Transition::Resolved);
    watch.update(clear, later, &unexpected).await;
}
