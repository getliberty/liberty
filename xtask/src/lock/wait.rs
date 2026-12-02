//! Waiting for a lock: the one wait of xtask, over one lock file or a set
//! of them (the verify slots). It polls, so the wait stays visible and a
//! waiter can say who it waits for; polling gives no order between
//! waiters (the first to retry wins), and a jitter keeps waiters from
//! retrying in step.

use std::time::{Duration, Instant};

use super::{Held, Holder, LockFile};

/// How often a waiter retries by default.
pub(crate) const POLL: Duration = Duration::from_secs(1);

/// What a holder that has not named itself yet is called: a lock is taken
/// a moment before its name file is written.
pub(crate) const UNNAMED: &str = "a run that has not named itself yet";

/// When a waiter tells who it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Report {
    /// Once, before the wait.
    Once,
    /// Before the wait, then again after each period while it lasts.
    Every(Duration),
    /// Before the wait, then whenever the holders change.
    OnChange,
}

/// How a waiter waits: how often it retries and when it reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaitPolicy {
    pub(crate) poll: Duration,
    pub(crate) report: Report,
}

impl WaitPolicy {
    /// Retry every [`POLL`], reporting as `report` says.
    pub(crate) const fn reporting(report: Report) -> Self {
        Self { poll: POLL, report }
    }
}

/// One report of a wait in progress.
#[derive(Debug)]
pub(crate) struct Waiting<'a> {
    /// Who holds each lock waited for; `None` for one whose holder has not
    /// named itself yet ([`UNNAMED`]).
    pub(crate) holders: &'a [Option<Holder>],
    /// How long this waiter has waited so far (about zero in the first report).
    pub(crate) waited: Duration,
}

/// Takes the first of `locks` that is free as `holder`, waiting while all
/// are held; `tell` hears who holds them as `policy` says, and its error
/// ends the wait.
pub(crate) fn wait_for_any(
    locks: &[LockFile],
    holder: &Holder,
    policy: WaitPolicy,
    mut tell: impl FnMut(&Waiting<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<Held> {
    anyhow::ensure!(
        !locks.is_empty(),
        "waiting for no lock would never end; pass at least one lock"
    );
    let started = Instant::now();
    let mut told: Option<(Duration, Vec<Option<Holder>>)> = None;
    loop {
        let mut holders = Vec::with_capacity(locks.len());
        for lock in locks {
            if let Some(held) = lock.try_lock(holder)? {
                return Ok(held);
            }
            holders.push(lock.named_holder()?);
        }
        let waited = started.elapsed();
        let due = match (&told, policy.report) {
            (None, _) => true,
            (Some(_), Report::Once) => false,
            (Some((at, _)), Report::Every(period)) => waited >= *at + period,
            (Some((_, last)), Report::OnChange) => *last != holders,
        };
        if due {
            tell(&Waiting {
                holders: &holders,
                waited,
            })?;
            told = Some((waited, holders));
        }
        std::thread::sleep(with_jitter(policy.poll));
    }
}

/// `poll` plus a random part below a quarter of it, so several waiters do
/// not retry in step (std's per-process random hash keys; no dependency for
/// a jitter).
fn with_jitter(poll: Duration) -> Duration {
    use std::hash::{BuildHasher as _, RandomState};
    let [random, ..] = RandomState::new().hash_one(Instant::now()).to_le_bytes();
    poll + poll / 4 * u32::from(random) / 256
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use camino::{Utf8Path, Utf8PathBuf};

    use super::{Report, WaitPolicy, wait_for_any};
    use crate::lock::{Holder, LockFile};

    fn lock(dir: &tempfile::TempDir, name: &str) -> LockFile {
        LockFile::new(Utf8PathBuf::from_path_buf(dir.path().join(name)).unwrap())
    }

    /// With no lock to take, the wait would never end: an error instead.
    #[test]
    fn waiting_for_no_lock_is_an_error() {
        let policy = WaitPolicy::reporting(Report::Once);
        let error = wait_for_any(&[], &holder("/waiter"), policy, |_| Ok(())).unwrap_err();
        assert!(format!("{error:#}").contains("no lock"), "{error:#}");
    }

    fn holder(checkout: &str) -> Holder {
        Holder::this(Utf8Path::new(checkout)).unwrap()
    }

    /// Waits for `locks` on a thread as `/waiter`, recording each report's
    /// holders (by checkout) and time; `release` runs meanwhile.
    fn reports(
        locks: Vec<LockFile>,
        report: Report,
        release: impl FnOnce(),
    ) -> Vec<(Vec<Option<String>>, Duration)> {
        let waiter = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let policy = WaitPolicy {
                poll: Duration::from_millis(20),
                report,
            };
            let held = wait_for_any(&locks, &holder("/waiter"), policy, |waiting| {
                let names = waiting
                    .holders
                    .iter()
                    .map(|h| h.as_ref().map(|h| h.checkout.to_string()))
                    .collect();
                seen.push((names, waiting.waited));
                Ok(())
            })
            .unwrap();
            drop(held);
            seen
        });
        release();
        waiter.join().unwrap()
    }

    #[test]
    fn a_free_lock_is_taken_without_a_report() {
        let dir = tempfile::tempdir().unwrap();
        let seen = reports(vec![lock(&dir, "a")], Report::Once, || {});
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[test]
    fn every_period_reports_at_once_and_again_while_it_waits() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(&dir, "a").try_lock(&holder("/one")).unwrap().unwrap();
        let every = Report::Every(Duration::from_millis(100));
        let seen = reports(vec![lock(&dir, "a")], every, || {
            std::thread::sleep(Duration::from_millis(350));
            drop(first);
        });
        assert!(seen.len() >= 2, "{seen:?}");
        assert_eq!(seen[0].0, [Some("/one".to_owned())]);
        assert!(seen[0].1 < Duration::from_millis(100), "{seen:?}");
        assert!(seen[1].1 >= Duration::from_millis(100), "{seen:?}");
    }

    #[test]
    fn once_reports_only_before_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(&dir, "a").try_lock(&holder("/one")).unwrap().unwrap();
        let seen = reports(vec![lock(&dir, "a")], Report::Once, || {
            std::thread::sleep(Duration::from_millis(200));
            drop(first);
        });
        assert_eq!(seen.len(), 1, "{seen:?}");
    }

    /// Of two held locks, the waiter takes whichever frees first, and
    /// reports again only when the holders change.
    #[test]
    fn on_change_reports_when_a_holder_changes_and_takes_any_free_lock() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (lock(&dir, "a"), lock(&dir, "b"));
        let first = a.try_lock(&holder("/one")).unwrap().unwrap();
        let second = b.try_lock(&holder("/two")).unwrap().unwrap();
        let (a2, b2) = (a.clone(), b.clone());
        let seen = reports(vec![a, b], Report::OnChange, move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(first);
            let third = a2.try_lock(&holder("/three")).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            drop(third);
            drop(second);
            drop(b2);
        });
        assert_eq!(
            seen[0].0,
            [Some("/one".to_owned()), Some("/two".to_owned())]
        );
        assert!(seen.len() <= 2, "reported without a change: {seen:?}");
    }
}
