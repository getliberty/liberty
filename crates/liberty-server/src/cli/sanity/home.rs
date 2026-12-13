//! Isolated per-install `0700` `HOME` directory resolution, creation, and
//! permission verification.

use std::fs::{self, DirBuilder, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::install::{InstallError, InstallUrl};

/// Resolves, creates (`0700` if missing), and verifies the isolated `HOME` dir.
pub(crate) fn prepare_home(
    explicit: Option<&Path>,
    url: &InstallUrl,
) -> Result<String, InstallError> {
    let path = resolve_home_path(explicit, url)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| InstallError::CreateHome {
            path: parent.to_owned(),
            source,
        })?;
    }
    create_private_dir(&path)?;
    verify_home_dir(&path)?;
    path.to_str()
        .map(str::to_owned)
        .ok_or(InstallError::HomeNotUtf8 { path })
}

fn resolve_home_path(explicit: Option<&Path>, url: &InstallUrl) -> Result<PathBuf, InstallError> {
    let raw = if let Some(path) = explicit {
        if path.is_absolute() {
            path.to_owned()
        } else {
            let cwd =
                std::env::current_dir().map_err(|source| InstallError::CurrentDir { source })?;
            cwd.join(path)
        }
    } else {
        default_config_root()?
            .join("liberty")
            .join("installs")
            .join(url.slug())
            .join("home")
    };
    // Strip trailing `/` and `.` components (preserving `/` for root) so
    // `O_NOFOLLOW` in `verify_home_dir` always inspects the leaf entry itself.
    Ok(raw.components().collect())
}

fn default_config_root() -> Result<PathBuf, InstallError> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Ok(path);
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let path = PathBuf::from(home);
        if path.is_absolute() {
            return Ok(path.join(".config"));
        }
    }
    Err(InstallError::CannotDeriveHome)
}

fn create_private_dir(path: &Path) -> Result<(), InstallError> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(source) => Err(InstallError::CreateHome {
            path: path.to_owned(),
            source,
        }),
    }
}

#[cfg(unix)]
fn verify_home_dir(path: &Path) -> Result<(), InstallError> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::MetadataExt as _;

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|errno| {
        if matches!(errno, rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) {
            InstallError::HomeNotDirectory {
                path: path.to_owned(),
            }
        } else {
            InstallError::CreateHome {
                path: path.to_owned(),
                source: std::io::Error::from(errno),
            }
        }
    })?;
    let meta = File::from(fd)
        .metadata()
        .map_err(|source| InstallError::CreateHome {
            path: path.to_owned(),
            source,
        })?;
    let euid = rustix::process::geteuid().as_raw();
    if meta.uid() != euid {
        return Err(InstallError::HomeWrongOwner {
            path: path.to_owned(),
            owner: meta.uid(),
            expected: euid,
        });
    }
    // Reject group/other bits AND setuid/setgid/sticky bits; require exact 0700.
    let mode = meta.mode() & 0o7777;
    if mode != 0o700 {
        return Err(InstallError::HomePermissionsTooOpen {
            path: path.to_owned(),
            mode,
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_home_dir(path: &Path) -> Result<(), InstallError> {
    let meta = fs::symlink_metadata(path).map_err(|source| InstallError::CreateHome {
        path: path.to_owned(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(InstallError::HomeNotDirectory {
            path: path.to_owned(),
        });
    }
    Ok(())
}
