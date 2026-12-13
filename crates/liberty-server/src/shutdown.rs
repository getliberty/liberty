//! The process's stop request (SIGINT or SIGTERM): [`install`] takes both
//! signals over at the very start of `serve`, before it connects, binds or
//! logs readiness, so a signal at any later point stops it cleanly instead
//! of killing it (the default action); [`ShutdownSignals::received`]
//! resolves on the first one, including one that arrived before it was
//! awaited. A handler that cannot be installed fails `serve` with
//! [`InstallError`], never a server that cannot be stopped gracefully.

use std::io;

use tokio::signal::unix::{Signal, SignalKind, signal};

/// The SIGINT and SIGTERM handlers of this process.
pub(crate) struct ShutdownSignals {
    interrupt: Signal,
    terminate: Signal,
}

/// A stop signal whose handler could not be installed.
#[derive(Debug, thiserror::Error)]
#[error(
    "cannot install the {signal} handler, so `liberty serve` could not stop gracefully: {source}; \
     check that the process may handle signals (no seccomp or sandbox rule denies it)"
)]
pub(crate) struct InstallError {
    signal: &'static str,
    #[source]
    source: io::Error,
}

/// Installs the SIGINT and SIGTERM handlers now.
pub(crate) fn install() -> Result<ShutdownSignals, InstallError> {
    install_with(signal)
}

/// [`install`] over `install` (the seam its failure test uses).
fn install_with(
    mut install: impl FnMut(SignalKind) -> io::Result<Signal>,
) -> Result<ShutdownSignals, InstallError> {
    let mut one = |kind, signal| install(kind).map_err(|source| InstallError { signal, source });
    Ok(ShutdownSignals {
        interrupt: one(SignalKind::interrupt(), "SIGINT")?,
        terminate: one(SignalKind::terminate(), "SIGTERM")?,
    })
}

impl ShutdownSignals {
    /// Resolves on the first SIGINT or SIGTERM since [`install`]
    /// (cancel-safe: a signal is never lost to a dropped wait).
    pub(crate) async fn received(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
        tracing::info!("shutdown signal received");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_handler_that_cannot_be_installed_fails_with_its_signal_named() {
        let refused = install_with(|kind| {
            if kind == SignalKind::terminate() {
                Err(io::Error::other("denied"))
            } else {
                signal(kind)
            }
        });
        let message = refused.err().unwrap().to_string();
        assert!(
            message.starts_with("cannot install the SIGTERM handler") && message.contains("denied"),
            "{message}"
        );
    }

    /// A SIGTERM that arrives after [`install`] but before anyone waits is
    /// kept, not lost and not fatal.
    #[tokio::test]
    async fn a_signal_before_the_wait_is_received() {
        let mut signals = install().unwrap();
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), signals.received())
            .await
            .unwrap();
    }
}
