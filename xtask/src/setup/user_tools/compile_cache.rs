//! Whether builds go through a compile cache (sccache as cargo's
//! `rustc-wrapper`), and how to turn it on. The wrapper is configured per
//! user (`~/.cargo/config.toml`), never in the repository's
//! `.cargo/config.toml`, so a contributor without sccache still builds.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::resolve::{SCCACHE, cargo_home};

/// The variables cargo reads the wrapper from, highest precedence first.
const WRAPPER_VARS: &[&str] = &["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"];

/// The compile cache builds use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CompileCache {
    /// sccache, set by `from` (a variable or a config file).
    Sccache { wrapper: String, from: String },
    /// Some other `rustc-wrapper`.
    Other { wrapper: String, from: String },
    /// No wrapper.
    None,
}

/// The compile cache for builds in `root`: the wrapper variables, then
/// `build.rustc-wrapper` in the config files cargo reads (the
/// `.cargo/config.toml` of `root` and its ancestors, nearest first, then
/// `$CARGO_HOME/config.toml`).
pub(crate) fn detect(root: &Utf8Path) -> anyhow::Result<CompileCache> {
    for var in WRAPPER_VARS {
        if let Some(wrapper) = std::env::var(var).ok().filter(|w| !w.is_empty()) {
            return Ok(classify(wrapper, format!("${var}")));
        }
    }
    for file in config_files(root) {
        if !file.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?;
        if let Some(wrapper) = wrapper_in(&text).with_context(|| format!("parsing {file}"))? {
            return Ok(classify(wrapper, file.to_string()));
        }
    }
    Ok(CompileCache::None)
}

/// `build.rustc-wrapper` in a cargo config file's `text`.
pub(crate) fn wrapper_in(text: &str) -> anyhow::Result<Option<String>> {
    let config: toml::Table = toml::from_str(text)?;
    let wrapper = config
        .get("build")
        .and_then(|build| build.get("rustc-wrapper"))
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .context("build.rustc-wrapper is not a string")
        })
        .transpose()?;
    Ok(wrapper.filter(|w| !w.is_empty()))
}

/// A wrapper whose file name is `sccache` is sccache.
pub(crate) fn classify(wrapper: String, from: String) -> CompileCache {
    let name = Utf8Path::new(&wrapper).file_stem().map(str::to_owned);
    if name.as_deref() == Some(SCCACHE.binary) {
        CompileCache::Sccache { wrapper, from }
    } else {
        CompileCache::Other { wrapper, from }
    }
}

fn config_files(root: &Utf8Path) -> Vec<Utf8PathBuf> {
    let mut files: Vec<Utf8PathBuf> = root
        .ancestors()
        .map(|dir| dir.join(".cargo").join("config.toml"))
        .collect();
    files.extend(cargo_home().map(|home| home.join("config.toml")));
    files
}

/// One line for the terminal: the cache in use, or how to enable one.
pub(crate) fn describe(cache: &CompileCache) -> String {
    match cache {
        CompileCache::Sccache { wrapper, from } => {
            format!("compile cache: sccache ({wrapper}, from {from})")
        }
        CompileCache::Other { wrapper, from } => format!(
            "compile cache: rustc-wrapper `{wrapper}` (from {from}) is not sccache; builds of other worktrees are not shared"
        ),
        CompileCache::None => format!(
            "compile cache: none; to share compiled crates across worktrees: {}, then add `[build]` `rustc-wrapper = \"sccache\"` to ~/.cargo/config.toml (never to the repository's .cargo/config.toml)",
            SCCACHE.install
        ),
    }
}

/// The line `verify` prints first. It never fails the run: a cache that
/// cannot be checked is reported as such, with the reason.
pub(crate) fn status_line(root: &Utf8Path) -> String {
    match detect(root) {
        Ok(cache) => describe(&cache),
        Err(error) => format!("compile cache: could not check ({error:#})"),
    }
}
