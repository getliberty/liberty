//! Locating the workspace this xtask belongs to.

use anyhow::Context as _;
use std::path::{Path, PathBuf};

use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::{Metadata, MetadataCommand};
use sha2::{Digest as _, Sha256};

/// The workspace root: the parent of the `xtask` crate.
pub fn root() -> anyhow::Result<Utf8PathBuf> {
    Utf8Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Utf8Path::to_path_buf)
        .context("the xtask crate has no parent directory")
}

/// Refuse to run from inside another checkout. A binary built in one
/// worktree acts on its own tree ([`root`]), so running it from a second
/// checkout would check files the caller never looked at: a false green.
pub fn refuse_foreign_checkout() -> anyhow::Result<()> {
    let root = root()?;
    let cwd = std::env::current_dir().context("reading the working directory")?;
    match foreign_checkout(root.as_std_path(), &cwd)? {
        Some(other) => anyhow::bail!(
            "this xtask belongs to the checkout at {root}, but the working directory is inside the checkout at {}; \
             run `cargo xtask` there (or that checkout's own target/debug/xtask)",
            other.display()
        ),
        None => Ok(()),
    }
}

/// The checkout enclosing `cwd` (nearest directory holding `xtask/Cargo.toml`)
/// when it is not `root`; `None` inside `root` or outside any checkout.
fn foreign_checkout(root: &Path, cwd: &Path) -> anyhow::Result<Option<PathBuf>> {
    let Some(enclosing) = cwd
        .ancestors()
        .find(|dir| dir.join("xtask/Cargo.toml").is_file())
    else {
        return Ok(None);
    };
    let canonical = |path: &Path| {
        std::fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))
    };
    let enclosing = canonical(enclosing)?;
    Ok((enclosing != canonical(root)?).then_some(enclosing))
}

/// Where upstream checkouts and downloads live (gitignored): `vendor/`, or
/// `$LIBERTY_VENDOR_DIR` when set (e.g. to share one checkout between worktrees).
/// A value that is not Unicode is an error, not a reason to use `vendor/`.
pub fn vendor_dir(root: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    Ok(crate::process::env_var(VENDOR_DIR_ENV)?
        .map_or_else(|| root.join("vendor"), Utf8PathBuf::from))
}

const VENDOR_DIR_ENV: &str = "LIBERTY_VENDOR_DIR";

/// Hex digits of the path hash kept: 48 bits, so two checkouts of one
/// machine collide with probability ~1e-9 even with a thousand of them.
const CHECKOUT_HASH_LEN: usize = 12;

/// A stable short name for the checkout at `root` (lowercase hex of its
/// path's SHA-256), to scope what several checkouts share: a test server, a
/// kept database, a generated file in the shared `vendor/`.
pub fn checkout_hash(root: &Utf8Path) -> String {
    let digest = Sha256::digest(root.as_str().as_bytes());
    let mut hex = hex::encode(digest);
    hex.truncate(CHECKOUT_HASH_LEN);
    hex
}

/// `cargo metadata` of the workspace at `root`, without resolving dependencies.
pub fn metadata(root: &Utf8Path) -> anyhow::Result<Metadata> {
    MetadataCommand::new()
        .current_dir(root)
        .no_deps()
        .other_options(vec!["--offline".to_owned()])
        .exec()
        .context("running cargo metadata")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::foreign_checkout;

    #[test]
    fn a_nested_checkout_is_foreign_and_its_own_tree_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let nested = main.join(".claude/worktrees/lane");
        for checkout in [&main, &nested] {
            fs::create_dir_all(checkout.join("xtask")).unwrap();
            fs::write(checkout.join("xtask/Cargo.toml"), "").unwrap();
            fs::create_dir_all(checkout.join("crates/a")).unwrap();
        }
        let foreign = foreign_checkout(&main, &nested.join("crates/a")).unwrap();
        assert_eq!(foreign, Some(fs::canonicalize(&nested).unwrap()));
        assert_eq!(
            foreign_checkout(&main, &main.join("crates/a")).unwrap(),
            None
        );
        assert_eq!(
            foreign_checkout(&main, dir.path()).unwrap(),
            None,
            "outside any checkout"
        );
    }
}
