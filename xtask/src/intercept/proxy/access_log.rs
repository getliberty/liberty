//! The proxy's record of what it saw: every request with its outcome, every
//! refused host, so new upstream hosts and paths surface as explicit failures.

use std::{
    collections::BTreeSet,
    fmt,
    fs::File,
    io::Write as _,
    sync::{Arc, Mutex, PoisonError},
};

use anyhow::Context as _;
use camino::Utf8Path;

use crate::intercept::hosts::HostPolicy;

/// Hosts whose TLS handshake the proxy refused.
pub type RefusedHosts = Arc<Mutex<BTreeSet<String>>>;

/// The first line the proxy could not write to its log, with the error.
pub(super) type LogFailure = Arc<Mutex<Option<String>>>;

#[derive(Debug)]
pub(super) struct AccessLog {
    refused_hosts: RefusedHosts,
    log: Mutex<File>,
    log_failure: LogFailure,
}

impl AccessLog {
    /// Starts a fresh log at `path`.
    pub(super) fn create(path: &Utf8Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
        }
        let log = File::create(path).with_context(|| format!("creating {path}"))?;
        Ok(Self {
            refused_hosts: RefusedHosts::default(),
            log: Mutex::new(log),
            log_failure: LogFailure::default(),
        })
    }

    pub(super) fn refused_hosts(&self) -> RefusedHosts {
        Arc::clone(&self.refused_hosts)
    }

    pub(super) fn log_failure(&self) -> LogFailure {
        Arc::clone(&self.log_failure)
    }

    /// Records a refused host, with its reason when the refusal is expected.
    pub(super) fn refused_host(&self, host: &str) {
        self.refused_hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(host.to_owned());
        match HostPolicy::of(host) {
            Some(HostPolicy::RefusedInert { reason }) => {
                self.log(format_args!("refused host {host} (expected: {reason})"));
            }
            Some(HostPolicy::Serve | HostPolicy::ServePreview) | None => {
                self.log(format_args!("refused unknown host {host}"));
            }
        }
    }

    /// Appends one line to the log. A failed write must not take the proxy
    /// down mid-run, so the first one is kept for
    /// [`ProxyHandle::check_log`](super::ProxyHandle::check_log).
    pub(super) fn log(&self, line: fmt::Arguments<'_>) {
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = writeln!(log, "{line}") {
            self.log_failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(|| format!("writing `{line}`: {error}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs::File, sync::Mutex};

    use super::{AccessLog, LogFailure, RefusedHosts};

    #[test]
    fn a_failed_log_write_is_kept_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy.log");
        std::fs::write(&path, "").unwrap();
        // A handle opened for reading only: every write to it fails.
        let access_log = AccessLog {
            refused_hosts: RefusedHosts::default(),
            log: Mutex::new(File::open(&path).unwrap()),
            log_failure: LogFailure::default(),
        };
        access_log.log(format_args!("first"));
        access_log.log(format_args!("second"));
        let failure = access_log.log_failure.lock().unwrap().clone().unwrap();
        assert!(failure.starts_with("writing `first`: "), "{failure}");
    }
}
