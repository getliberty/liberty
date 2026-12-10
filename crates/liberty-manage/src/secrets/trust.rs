//! Which secret files are trusted (a key file, the Sanity CLI token file
//! `liberty-server` installs), and opening one without blocking.
//!
//! A secret file is trusted when:
//! - it is a regular file (a directory, FIFO, socket or device is refused;
//!   the open is non-blocking, so a FIFO without a writer cannot hang
//!   startup);
//! - the server's effective user or root owns it (PostgreSQL's rule for
//!   `ssl_key_file`, `check_ssl_key_file_permissions` in
//!   `src/backend/libpq/be-secure-common.c`): another user could read
//!   every key, or plant a primary key (or token) of their choosing;
//! - no group or other permission bit is set (the mask of OpenSSH's
//!   `sshkey_perm_ok` in `authfile.c`, which OpenSSH applies only to the
//!   user's own files; here it applies to every file). 0600 and 0400 pass.
//!
//! Owner and mode are read from the opened handle (`fstat`), so the file
//! checked is the file read. A symbolic link is followed and its target
//! checked.

use std::fs::File;
use std::path::Path;

use super::error::KeyError;

/// Why an owner and mode are not trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Distrust {
    /// Owned by someone other than the server's user or root.
    WrongOwner { owner: u32 },
    /// Group or others may access it.
    Exposed { mode: u32 },
}

/// The rule above, for a file owned by `owner` with permission bits `mode`,
/// read by a process running as `euid`.
pub(super) fn judge(owner: u32, mode: u32, euid: u32) -> Result<(), Distrust> {
    if owner != euid && owner != 0 {
        return Err(Distrust::WrongOwner { owner });
    }
    let mode = mode & 0o777;
    let group_and_other = mode & 0o077;
    if group_and_other == 0 {
        Ok(())
    } else {
        Err(Distrust::Exposed { mode })
    }
}

/// Why a secret file was not opened: the rule above, or the open itself.
/// Each caller names the file in its own error.
#[derive(Debug)]
pub enum Untrusted {
    /// There is no file at the path.
    Missing,
    /// It could not be opened or its metadata read.
    Unreadable(std::io::Error),
    /// It is not a regular file.
    NotAFile,
    /// Owned by `owner`, neither the server's effective user (`expected`)
    /// nor root.
    WrongOwner {
        /// The file's owner.
        owner: u32,
        /// The server's effective user.
        expected: u32,
    },
    /// Group or others may access it (`mode`: its permission bits).
    Exposed {
        /// Its permission bits (`& 0o777`).
        mode: u32,
    },
    /// The platform has no Unix owners and permission bits to check.
    Uncheckable,
}

/// Opens the secret file at `path` (a key file, the Sanity CLI's token
/// file) and checks it against the rule above, on the opened handle.
#[cfg(unix)]
pub fn open_trusted(path: &Path) -> Result<File, Untrusted> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::MetadataExt as _;

    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|errno| {
        let source = std::io::Error::from(errno);
        match source.kind() {
            std::io::ErrorKind::NotFound => Untrusted::Missing,
            _ => Untrusted::Unreadable(source),
        }
    })?;
    let file = File::from(fd);
    let metadata = file.metadata().map_err(Untrusted::Unreadable)?;
    if !metadata.is_file() {
        return Err(Untrusted::NotAFile);
    }
    let euid = rustix::process::geteuid().as_raw();
    judge(metadata.uid(), metadata.mode(), euid).map_err(|distrust| match distrust {
        Distrust::WrongOwner { owner } => Untrusted::WrongOwner {
            owner,
            expected: euid,
        },
        Distrust::Exposed { mode } => Untrusted::Exposed { mode },
    })?;
    Ok(file)
}

/// Without Unix owners and permission bits nothing can be trusted.
#[cfg(not(unix))]
pub fn open_trusted(_path: &Path) -> Result<File, Untrusted> {
    Err(Untrusted::Uncheckable)
}

/// The key file at `path`, opened by [`open_trusted`], a refusal named as
/// a [`KeyError`].
pub(super) fn open_key_file(path: &Path) -> Result<File, KeyError> {
    let path_buf = || path.to_owned();
    open_trusted(path).map_err(|untrusted| match untrusted {
        Untrusted::Missing => KeyError::Missing { path: path_buf() },
        Untrusted::Unreadable(source) => KeyError::Unreadable {
            path: path_buf(),
            source,
        },
        Untrusted::NotAFile => KeyError::NotAFile { path: path_buf() },
        Untrusted::WrongOwner { owner, expected } => KeyError::WrongOwner {
            path: path_buf(),
            owner,
            expected,
        },
        Untrusted::Exposed { mode } => KeyError::Exposed {
            path: path_buf(),
            mode,
        },
        Untrusted::Uncheckable => KeyError::Uncheckable { path: path_buf() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: u32 = 501;
    const OTHER: u32 = 502;

    #[test]
    fn owner_must_be_the_server_user_or_root() {
        assert_eq!(judge(SERVER, 0o600, SERVER), Ok(()));
        assert_eq!(judge(0, 0o400, SERVER), Ok(()));
        assert_eq!(
            judge(OTHER, 0o600, SERVER),
            Err(Distrust::WrongOwner { owner: OTHER })
        );
        // Root reading another user's file: still refused.
        assert_eq!(
            judge(OTHER, 0o600, 0),
            Err(Distrust::WrongOwner { owner: OTHER })
        );
    }

    #[test]
    fn mode_must_have_no_group_or_other_bit() {
        assert_eq!(judge(SERVER, 0o100_600, SERVER), Ok(()));
        for mode in [0o640, 0o604, 0o610, 0o601, 0o644] {
            assert_eq!(
                judge(SERVER, 0o100_000 | mode, SERVER),
                Err(Distrust::Exposed { mode })
            );
        }
    }
}
