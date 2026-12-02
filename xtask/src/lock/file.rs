//! A lock file: an exclusive advisory lock (`flock`) on `<path>`, and the
//! [`Holder`] in `<path>.holder.toml`. The kernel drops the lock when its
//! holder exits, however it exits, so a crashed run never keeps a lock:
//! there is no stale state to detect.
//!
//! The lock lives on the open file description, so it relies on that file
//! never reaching a child process: std opens files with `O_CLOEXEC`, so a
//! cargo or nextest child does not inherit it and cannot keep the lock
//! after the run exits.
//!
//! The holder is written to a temporary file and renamed into place, so a
//! reader sees a whole holder, never a half-written one. (It cannot live in
//! the locked file: a rename would replace the locked inode.) A reader may
//! briefly see the previous holder while a new one has the lock but has not
//! renamed its name in yet. Waiting for a held lock is [`super::wait`].

use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::Holder;

/// A lock at one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockFile(Utf8PathBuf);

/// A held lock; dropping it (or exiting) releases it.
#[derive(Debug)]
pub struct Held {
    _file: File,
}

impl LockFile {
    pub fn new(path: Utf8PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Utf8Path {
        &self.0
    }

    fn holder_path(&self) -> Utf8PathBuf {
        Utf8PathBuf::from(format!("{}.holder.toml", self.0))
    }

    fn open(&self) -> anyhow::Result<File> {
        if let Some(dir) = self.0.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.0)
            .with_context(|| format!("opening the lock {}", self.0))
    }

    /// Takes the lock as `holder`, or `None` when someone else holds it.
    pub fn try_lock(&self, holder: &Holder) -> anyhow::Result<Option<Held>> {
        let file = self.open()?;
        match file.try_lock() {
            Ok(()) => {
                self.name(holder)?;
                Ok(Some(Held { _file: file }))
            }
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("locking {}", self.0))
            }
        }
    }

    /// The holder of the lock, or `None` when nobody holds it. Probes with a
    /// non-blocking lock that it releases at once.
    pub fn holder(&self) -> anyhow::Result<Option<Holder>> {
        let file = self.open()?;
        match file.try_lock() {
            Ok(()) => Ok(None),
            Err(TryLockError::WouldBlock) => self.named_holder(),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("probing the lock {}", self.0))
            }
        }
    }

    /// The holder the name file records, held or not; `None` while a new
    /// holder has not named itself yet.
    pub fn named_holder(&self) -> anyhow::Result<Option<Holder>> {
        let path = self.holder_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => Holder::from_text(&path, &text).map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {path}")),
        }
    }

    /// Records `holder`: a temporary file renamed over the name file.
    fn name(&self, holder: &Holder) -> anyhow::Result<()> {
        crate::fs::replace_file(&self.holder_path(), holder.to_text()?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use camino::{Utf8Path, Utf8PathBuf};

    use super::{Holder, LockFile};

    fn lock(dir: &tempfile::TempDir) -> LockFile {
        LockFile::new(Utf8PathBuf::from_path_buf(dir.path().join("a/p.lock")).unwrap())
    }

    fn holder(checkout: &str) -> Holder {
        Holder::this(Utf8Path::new(checkout)).unwrap()
    }

    #[test]
    fn a_second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock(&dir);
        let first = lock
            .try_lock(&holder("/one"))
            .unwrap()
            .expect("free at first");
        assert!(lock.try_lock(&holder("/two")).unwrap().is_none());
        drop(first);
        assert!(lock.try_lock(&holder("/two")).unwrap().is_some());
    }

    #[test]
    fn the_holder_is_named_while_held_and_none_once_released() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock(&dir);
        assert_eq!(lock.holder().unwrap(), None);
        let held = lock.try_lock(&holder("/one")).unwrap().unwrap();
        // The probe runs on another open file description, as another
        // process would.
        let seen = lock.holder().unwrap().expect("held");
        assert_eq!(seen.checkout, "/one");
        drop(held);
        assert_eq!(lock.holder().unwrap(), None);
    }
}
