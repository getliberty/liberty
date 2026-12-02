//! Who holds a lock: written next to the locked file when it is taken, read
//! by whoever waits for it or lists it.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

/// A lock's holder: a process of some checkout running some command.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Holder {
    pub pid: u32,
    /// The holder's process group: `runs stop` signals it (the run and the
    /// children it started), never a process by name.
    pub group: u32,
    pub checkout: Utf8PathBuf,
    /// The command line, `cargo xtask …`.
    pub command: String,
    /// Seconds since the Unix epoch.
    pub started: u64,
}

impl Holder {
    /// This process, working in `checkout`.
    pub fn this(checkout: &Utf8Path) -> anyhow::Result<Self> {
        let pid = rustix::process::getpid();
        let group = rustix::process::getpgrp();
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .context("reading the clock for the lock holder's start time")?
            .as_secs();
        let args: Vec<String> = std::env::args().skip(1).collect();
        Ok(Self {
            pid: pid.as_raw_nonzero().get().unsigned_abs(),
            group: group.as_raw_nonzero().get().unsigned_abs(),
            checkout: checkout.to_owned(),
            command: format!("cargo xtask {}", args.join(" ")),
            started,
        })
    }

    pub(super) fn to_text(&self) -> anyhow::Result<String> {
        toml::to_string(self).context("writing a lock holder")
    }

    pub(super) fn from_text(path: &Utf8Path, text: &str) -> anyhow::Result<Self> {
        toml::from_str(text).with_context(|| {
            format!("{path} does not name a lock holder; delete it if no run holds its lock")
        })
    }
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            pid,
            checkout,
            command,
            ..
        } = self;
        write!(f, "pid {pid} in {checkout}: `{command}`")
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::Holder;

    #[test]
    fn a_holder_round_trips_through_its_text() {
        let holder = Holder::this(Utf8Path::new("/work/a")).unwrap();
        let text = holder.to_text().unwrap();
        assert_eq!(
            Holder::from_text(Utf8Path::new("x"), &text).unwrap(),
            holder
        );
        assert_eq!(holder.pid, std::process::id());
    }

    #[test]
    fn a_file_that_is_no_holder_is_an_error_naming_it() {
        let error = Holder::from_text(Utf8Path::new("/t/slot-0.holder"), "me (pid 1)")
            .unwrap_err()
            .to_string();
        assert!(error.contains("/t/slot-0.holder"), "{error}");
    }
}
