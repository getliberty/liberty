//! One Studio e2e run per repository (every worktree of it). Every run
//! serves the Studio on the fixed port 3339 (the only origin the suite's
//! CORS setup allows) and builds it in the one upstream checkout under
//! `vendor/`, so two runs at once would fight over both. The lock lives
//! under the git common dir, so a second clone of the repository is not
//! ordered by it: there the port check (`server::refuse_running_studio`)
//! refuses the second run instead.
//!
//! A run waits for the lock while holding its verify slot: the slot is taken
//! first in every run, so the order is the same everywhere and cannot
//! deadlock, at the cost of a slot idling while it waits. The wait says so
//! every [`REPORT_EVERY`].

use std::{io::Write as _, time::Duration};

use anyhow::Context as _;
use camino::Utf8Path;

use crate::lock::{
    Held, Holder, LockFile, Report, UNNAMED, WaitPolicy, Waiting, repository_lock, wait_for_any,
};

/// The lock's file name under the git common dir.
const NAME: &str = "liberty-studio-e2e.lock";

/// How often a waiting run says it is still waiting.
const REPORT_EVERY: Duration = Duration::from_mins(1);

/// The Studio e2e lock, as seen from the checkout at `root`.
pub(crate) fn studio_e2e_lock(root: &Utf8Path) -> anyhow::Result<LockFile> {
    repository_lock(root, NAME)
}

/// Takes the Studio e2e lock for the checkout at `root`, saying who holds it
/// and how long this run has waited. Released when the guard drops.
pub(super) fn take(root: &Utf8Path) -> anyhow::Result<Held> {
    let lock = studio_e2e_lock(root)?;
    let policy = WaitPolicy::reporting(Report::Every(REPORT_EVERY));
    wait_for_any(
        std::slice::from_ref(&lock),
        &Holder::this(root)?,
        policy,
        |waiting| {
            writeln!(std::io::stderr().lock(), "{}", message(&lock, waiting))
                .context("printing the studio-e2e lock holder")
        },
    )
}

fn message(lock: &LockFile, waiting: &Waiting<'_>) -> String {
    let by = match waiting.holders {
        [Some(other)] => format!("{} ({other})", other.checkout),
        _ => UNNAMED.to_owned(),
    };
    match waiting.waited.as_secs() / 60 {
        0 => format!(
            "waiting for the studio-e2e lock held by {by}; one Studio e2e run per repository \
             (lock {})",
            lock.path()
        ),
        minutes => format!("still waiting for the studio-e2e lock held by {by}: {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use camino::{Utf8Path, Utf8PathBuf};

    use super::message;
    use crate::lock::{Holder, LockFile, Waiting};

    #[test]
    fn the_first_message_names_the_holder_and_later_ones_the_minutes_waited() {
        let lock = LockFile::new(Utf8PathBuf::from("/git/liberty-studio-e2e.lock"));
        let holder = Holder::this(Utf8Path::new("/work/a")).unwrap();
        let first = message(
            &lock,
            &Waiting {
                holders: &[Some(holder)],
                waited: Duration::ZERO,
            },
        );
        assert!(
            first.starts_with("waiting for the studio-e2e lock held by /work/a ("),
            "{first}"
        );
        assert!(
            first.ends_with("(lock /git/liberty-studio-e2e.lock)"),
            "{first}"
        );
        let later = message(
            &lock,
            &Waiting {
                holders: &[None],
                waited: Duration::from_secs(185),
            },
        );
        assert_eq!(
            later,
            "still waiting for the studio-e2e lock held by a run that has not named itself yet: 3 min"
        );
    }
}
