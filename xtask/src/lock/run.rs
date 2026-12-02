//! The run lock: one `verify` (or `ready`, `mutants`) at a time per checkout
//! (agentic/checkout-run-lock). Two runs in one checkout share its
//! `target/`, its test Postgres and its kept databases, so the second would
//! drop what the first is using. It refuses instead, naming the holder.

use camino::Utf8Path;

use super::{Held, Holder, LockFile, UNNAMED};
use crate::workspace;

/// The run lock of the checkout at `root`: `<target>/verify.lock`.
pub fn run_lock(root: &Utf8Path) -> anyhow::Result<LockFile> {
    let target = workspace::metadata(root)?.target_directory;
    Ok(LockFile::new(target.join("verify.lock")))
}

/// Takes the run lock of `root` until the returned guard drops; fails when
/// another run of this checkout holds it.
pub fn take_run_lock(root: &Utf8Path) -> anyhow::Result<Held> {
    take(&run_lock(root)?, &Holder::this(root)?)
}

fn take(lock: &LockFile, holder: &Holder) -> anyhow::Result<Held> {
    if let Some(held) = lock.try_lock(holder)? {
        return Ok(held);
    }
    let by = match lock.named_holder()? {
        Some(other) => other.to_string(),
        None => UNNAMED.to_owned(),
    };
    anyhow::bail!(
        "another run uses this checkout ({by}); one verify, ready or mutants run at a time per checkout \
         (lock {}). Wait for it, or stop it with `cargo xtask runs stop`",
        lock.path()
    )
}

#[cfg(test)]
mod tests {
    use camino::{Utf8Path, Utf8PathBuf};

    use super::{Holder, LockFile, take};

    #[test]
    fn a_second_run_is_refused_naming_the_first_and_how_to_stop_it() {
        let dir = tempfile::tempdir().unwrap();
        let lock =
            LockFile::new(Utf8PathBuf::from_path_buf(dir.path().join("verify.lock")).unwrap());
        let first = Holder::this(Utf8Path::new("/work/a")).unwrap();
        let held = take(&lock, &first).unwrap();
        let error = take(&lock, &first).unwrap_err().to_string();
        assert!(error.contains(&format!("pid {}", first.pid)), "{error}");
        assert!(error.contains("`cargo xtask runs stop`"), "{error}");
        drop(held);
        take(&lock, &first).unwrap();
    }
}
