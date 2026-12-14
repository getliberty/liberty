//! Poll a bounded local backup report independently of browser traffic.
//! Never expose file paths, unvalidated strings or parse diagnostics.

use std::path::Path;
use std::sync::PoisonError;

use liberty_core::ManagementLimits;
use liberty_manage::instance::{BackupReport, BackupState};
use tokio::io::AsyncReadExt as _;

use super::SystemMetricsReader;

const UNAVAILABLE: BackupReport = BackupReport {
    state: BackupState::Unavailable,
    started_at: None,
    completed_at: None,
};

impl SystemMetricsReader {
    /// Driven by the listener's lifetime, without a detached background task.
    pub(crate) async fn monitor_backups(&self, path: Option<&Path>) -> ! {
        let Some(path) = path else {
            std::future::pending().await
        };
        let mut previous = None;
        loop {
            let report = match read(path).await {
                Ok(report) => report,
                Err(reason) => {
                    if previous != Some(BackupState::Unavailable) {
                        tracing::warn!(?reason, "cannot read backup status");
                    }
                    UNAVAILABLE
                }
            };
            previous = Some(report.state);
            *self.backup.lock().unwrap_or_else(PoisonError::into_inner) = Some(report);
            tokio::time::sleep(ManagementLimits::BACKUP_REPORT_INTERVAL).await;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Io(std::io::ErrorKind),
    File,
    Json(serde_json::error::Category),
    Oversize,
    Invalid,
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.kind())
    }
}

async fn read(path: &Path) -> Result<BackupReport, Failure> {
    let metadata = tokio::fs::symlink_metadata(path).await?;
    if !metadata.is_file() {
        return Err(Failure::File);
    }
    let file = tokio::fs::File::open(path).await?;
    let limit = ManagementLimits::BACKUP_REPORT_BYTES;
    let mut bytes = Vec::new();
    let size = file.take(limit + 1).read_to_end(&mut bytes).await?;
    if size as u64 > limit {
        return Err(Failure::Oversize);
    }
    parse(&bytes)
}

fn parse(bytes: &[u8]) -> Result<BackupReport, Failure> {
    let report: BackupReport =
        serde_json::from_slice(bytes).map_err(|error| Failure::Json(error.classify()))?;
    let started = report.started_at.ok_or(Failure::Invalid)?;
    match (report.state, report.completed_at) {
        (BackupState::Running | BackupState::Failed, None) => Ok(report),
        (BackupState::Completed | BackupState::Failed, Some(end)) if end >= started => Ok(report),
        _ => Err(Failure::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_valid_time_range_and_known_fields_can_reach_the_console() {
        let mut input = serde_json::json!({
            "state":"completed", "startedAt":"2026-01-02T00:00:00Z", "completedAt":null
        });
        let decode = |value: &serde_json::Value| parse(value.to_string().as_bytes());
        assert_eq!(decode(&input), Err(Failure::Invalid));
        input["completedAt"] = "2026-01-01T00:00:00Z".into();
        assert_eq!(decode(&input), Err(Failure::Invalid));
        input["completedAt"] = "2026-01-02T00:01:00Z".into();
        assert_eq!(decode(&input).unwrap().state, BackupState::Completed);
        input["path"] = "/private".into();
        assert_eq!(
            decode(&input),
            Err(Failure::Json(serde_json::error::Category::Data))
        );
    }

    #[tokio::test]
    async fn bounds_the_read_and_reloads_after_atomic_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report");
        assert_eq!(
            read(&path).await,
            Err(Failure::Io(std::io::ErrorKind::NotFound))
        );
        std::fs::write(
            &path,
            vec![b' '; usize::try_from(ManagementLimits::BACKUP_REPORT_BYTES).unwrap() + 1],
        )
        .unwrap();
        assert_eq!(read(&path).await, Err(Failure::Oversize));
        let next = dir.path().join("next");
        std::fs::write(
            &next,
            br#"{"state":"running","startedAt":"2026-01-02T00:00:00Z"}"#,
        )
        .unwrap();
        std::fs::rename(next, &path).unwrap();
        assert_eq!(read(&path).await.unwrap().state, BackupState::Running);
    }
}
