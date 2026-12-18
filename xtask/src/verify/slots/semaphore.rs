//! A counting semaphore across processes: `capacity` lock files
//! ([`crate::lock::LockFile`]) in one directory. A crashed run never keeps
//! a slot (the kernel drops its `flock`), and each slot names its
//! [`Holder`], so a waiting run says who it waits for.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::SlotPolicy;
use crate::lock::{Held, Holder, LockFile, Report, WaitPolicy, Waiting, wait_for_any};

/// The directory of the slot files for one capacity.
#[derive(Debug)]
pub(crate) struct SlotDir(Utf8PathBuf);

impl SlotDir {
    /// The slots of `capacity` under `base`, created if missing. Each
    /// capacity has its own directory (`capacity-<n>`), so runs configured
    /// with different counts never read one set of files as two different
    /// semaphores; they do not limit each other either, so keep
    /// `LIBERTY_VERIFY_SLOTS` the same across a machine.
    pub(crate) fn new(base: &Utf8Path, policy: &SlotPolicy) -> anyhow::Result<Self> {
        let path = base.join(format!("capacity-{}", policy.capacity));
        std::fs::create_dir_all(&path).with_context(|| format!("creating {path}"))?;
        Ok(Self(path))
    }

    /// The lock of slot `n`.
    pub(crate) fn slot(&self, n: usize) -> LockFile {
        LockFile::new(self.0.join(format!("slot-{n}")))
    }
}

/// A held slot; dropping it (or exiting) releases it.
pub(crate) type Slot = Held;

/// Takes a slot of `dir`, waiting while all `policy.capacity` are held.
/// `holder` names this run; `waiting` gets the holders each time they
/// change while this run waits; its error ends the wait.
pub(crate) fn acquire(
    dir: &SlotDir,
    policy: &SlotPolicy,
    holder: &Holder,
    waiting: impl FnMut(&Waiting<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<Slot> {
    let slots: Vec<LockFile> = (0..policy.capacity.get()).map(|n| dir.slot(n)).collect();
    let wait = WaitPolicy {
        poll: policy.poll,
        report: Report::OnChange,
    };
    wait_for_any(&slots, holder, wait, waiting)
}
