//! Finding the external tools the ladder runs that are installed per user,
//! not by setup (`typos`, `cargo-shear`, `sccache`): one resolver for all of them, with an
//! install hint when one is missing. `PATH` first, then cargo's own bin
//! directory (`$CARGO_HOME/bin`, by default `~/.cargo/bin`), which agent and
//! IDE shells often leave off `PATH`.

use std::ffi::OsStr;
use std::fmt;

use camino::{Utf8Path, Utf8PathBuf};

/// A user-installed tool and how to install it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tool {
    pub(crate) binary: &'static str,
    pub(crate) install: &'static str,
}

/// The spell checker of the `lint` stage (config: `.typos.toml`).
pub(crate) const TYPOS: Tool = Tool {
    binary: "typos",
    install: "cargo install --locked typos-cli",
};

/// The unused-dependency check of the `lint` stage (config:
/// `[package.metadata.cargo-shear]` in a manifest).
pub(crate) const SHEAR: Tool = Tool {
    binary: "cargo-shear",
    install: "cargo install --locked cargo-shear",
};

/// The compile cache shared by every worktree (see `compile_cache`).
pub(crate) const SCCACHE: Tool = Tool {
    binary: "sccache",
    install: "brew install sccache (macOS), or cargo install sccache --locked",
};

/// A tool that is on no searched directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Missing {
    pub(crate) tool: Tool,
    /// Cargo's bin directory, when it could be named.
    pub(crate) cargo_bin: Option<Utf8PathBuf>,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Tool { binary, install } = self.tool;
        match &self.cargo_bin {
            Some(bin) => write!(
                f,
                "`{binary}` is not on PATH or in {bin}; install it: {install} (cargo installs into {bin}; put it on PATH)"
            ),
            None => write!(
                f,
                "`{binary}` is not on PATH (and neither CARGO_HOME nor HOME is set); install it: {install}"
            ),
        }
    }
}

impl std::error::Error for Missing {}

/// Where `tool` is: the first match on `PATH`, else in cargo's bin
/// directory.
pub(crate) fn find(tool: Tool) -> Result<Utf8PathBuf, Missing> {
    search(tool, std::env::var_os("PATH").as_deref(), cargo_bin())
}

/// [`find`] over an explicit `PATH` value and cargo bin directory. An unset
/// `PATH` searches nothing on it.
pub(crate) fn search(
    tool: Tool,
    path: Option<&OsStr>,
    cargo_bin: Option<Utf8PathBuf>,
) -> Result<Utf8PathBuf, Missing> {
    let on_path = path
        .iter()
        .flat_map(std::env::split_paths)
        .filter_map(|dir| Utf8PathBuf::from_path_buf(dir).ok());
    let found = on_path
        .chain(cargo_bin.clone())
        .map(|dir| dir.join(tool.binary))
        .find(|candidate| is_executable(candidate));
    found.ok_or(Missing { tool, cargo_bin })
}

/// `$CARGO_HOME/bin`, or `~/.cargo/bin`.
fn cargo_bin() -> Option<Utf8PathBuf> {
    cargo_home().map(|home| home.join("bin"))
}

/// `$CARGO_HOME`, or `~/.cargo`; `None` when neither variable is set (or
/// not UTF-8).
pub(crate) fn cargo_home() -> Option<Utf8PathBuf> {
    let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    var("CARGO_HOME")
        .map(Utf8PathBuf::from)
        .or_else(|| var("HOME").map(|home| Utf8PathBuf::from(home).join(".cargo")))
}

fn is_executable(path: &Utf8Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}
