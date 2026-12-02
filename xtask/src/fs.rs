//! Small file-system helpers the commands share: one implementation each.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

/// Removes the file at `path`; a file that is not there is the goal state,
/// any other failure is an error naming the path.
pub fn remove_if_present(path: &Utf8Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {path}")),
    }
}

/// Makes `dir` an empty directory: removes what was there, then creates it.
pub fn reset_dir(dir: &Utf8Path) -> anyhow::Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("clearing {dir}"))?;
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))
}

/// Replaces the file at `path` with `contents` atomically: the contents go
/// to a temporary file next to it, which is then renamed over `path`. A
/// reader sees the old file or the new one, never a truncated one; two
/// writers at once leave one whole file. The temporary name is unique per
/// process and call, so concurrent writers never share one.
pub fn replace_file(path: &Utf8Path, contents: &[u8]) -> anyhow::Result<()> {
    let temporary = temporary_path(path);
    let replaced = std::fs::write(&temporary, contents)
        .with_context(|| format!("writing {temporary}"))
        .and_then(|()| rename(&temporary, path));
    keep_error_and_clean_up(replaced, &temporary)
}

/// [`replace_file`] for a file readable by its owner only (mode 0600).
pub fn replace_private_file(path: &Utf8Path, contents: &[u8]) -> anyhow::Result<()> {
    let temporary = temporary_path(path);
    let replaced = write_new_private(&temporary, contents).and_then(|()| rename(&temporary, path));
    keep_error_and_clean_up(replaced, &temporary)
}

/// Creates the file at `path`, readable by its owner only, with `contents`,
/// unless it exists: then it is left as it is and the result is `false`.
/// Atomic: the whole file appears at once (a hard link to a complete
/// temporary file), and of two creators at once exactly one wins.
pub fn create_private_file(path: &Utf8Path, contents: &[u8]) -> anyhow::Result<bool> {
    let temporary = temporary_path(path);
    let linked = write_new_private(&temporary, contents).and_then(|()| {
        match std::fs::hard_link(&temporary, path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error).with_context(|| format!("linking {temporary} to {path}")),
        }
    });
    crate::cleanup::finish(
        linked,
        remove_if_present(&temporary),
        "removing the temporary file",
    )
}

/// The text of the owner-only file at `path` (a secrets file): an error
/// with `missing` (what the file holds and how to create it) when it does
/// not exist, and one naming the fix when others may read it.
pub(crate) fn read_private_file(path: &Utf8Path, missing: &str) -> anyhow::Result<String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("{path} is missing: {missing}")
        }
        Err(error) => return Err(error).with_context(|| format!("reading {path}")),
    };
    refuse_shared(path)?;
    Ok(text)
}

/// A secrets file others can read is refused, as ssh refuses a shared key.
fn refuse_shared(path: &Utf8Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(path)
            .with_context(|| format!("reading the mode of {path}"))?
            .permissions()
            .mode();
        // The group and other permission bits.
        let shared = mode & 0o077;
        anyhow::ensure!(
            shared == 0,
            "{path} is readable by other users (mode {:o}); run `chmod 600 {path}`",
            mode & 0o777
        );
    }
    Ok(())
}

/// Writes `contents` to `path`, readable by the owner only (mode 0600). The
/// mode is set before the contents go in, also on a file an older run left.
pub fn write_private(path: &Utf8Path, contents: &[u8]) -> anyhow::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    write_private_with(path, contents, options)
}

/// [`write_private`] to a file that must not exist yet: an existing file or
/// symlink at a temporary's name is refused, never written through.
fn write_new_private(path: &Utf8Path, contents: &[u8]) -> anyhow::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    write_private_with(path, contents, options)
}

fn write_private_with(
    path: &Utf8Path,
    contents: &[u8],
    mut options: std::fs::OpenOptions,
) -> anyhow::Result<()> {
    use std::io::Write as _;
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .with_context(|| format!("opening {path}"))?;
    #[cfg(unix)]
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("making {path} private"))?;
    file.write_all(contents)
        .with_context(|| format!("writing {path}"))
}

fn temporary_path(path: &Utf8Path) -> Utf8PathBuf {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    Utf8PathBuf::from(format!("{path}.{}.{call}.tmp", std::process::id()))
}

fn rename(from: &Utf8Path, to: &Utf8Path) -> anyhow::Result<()> {
    std::fs::rename(from, to).with_context(|| format!("renaming {from} to {to}"))
}

/// On failure, removes `temporary`: the failure is the error to report,
/// first; a failed clean-up is appended to it, never reported in its place.
fn keep_error_and_clean_up(result: anyhow::Result<()>, temporary: &Utf8Path) -> anyhow::Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(error) => crate::cleanup::finish(
            Err(error),
            remove_if_present(temporary),
            "removing the temporary file",
        ),
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;

    use super::{create_private_file, remove_if_present, replace_file};

    #[test]
    fn removes_a_file_and_accepts_a_missing_one_but_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let file = root.join("f");
        std::fs::write(&file, "x").unwrap();
        remove_if_present(&file).unwrap();
        assert!(!file.exists());
        remove_if_present(&file).unwrap();
        let error = remove_if_present(&root).unwrap_err();
        assert!(
            format!("{error:#}").starts_with(&format!("removing {root}")),
            "{error:#}"
        );
    }

    /// A reader that opened the file before a replace keeps reading the whole
    /// old content (the new content arrives by rename, never by truncating
    /// the file in place), and no temporary file is left behind.
    #[test]
    fn replaces_a_file_by_rename_and_leaves_no_temporary_file() {
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let file = root.join("f");
        replace_file(&file, b"old content").unwrap();
        let mut reader = std::fs::File::open(&file).unwrap();

        replace_file(&file, b"new").unwrap();

        let mut seen = String::new();
        reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old content");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["f"]);
    }

    /// A failed replace leaves no temporary file behind and reports the
    /// failure itself, not the clean-up.
    #[test]
    fn a_failed_replace_removes_its_temporary_file_and_keeps_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let target = root.join("d");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside"), "x").unwrap();

        let error = replace_file(&target, b"new").unwrap_err();

        assert!(format!("{error:#}").starts_with("renaming "), "{error:#}");
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["d"]);
    }

    /// The first creator wins and the file is whole; a second leaves it and
    /// no temporary file behind.
    #[test]
    fn creates_a_private_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let file = root.join("f");
        assert!(create_private_file(&file, b"first").unwrap());
        assert!(!create_private_file(&file, b"second").unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["f"]);
    }
}
