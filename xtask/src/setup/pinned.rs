//! Cargo-installed tools at the version `.config/tools.toml` pins (its one
//! home): setup installs each into `vendor/.tools`, and a command that runs
//! one finds it there ([`installed`]), at that version or not at all.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::Deserialize;

use super::command::Step;
use crate::process as exec;

/// The pin file, relative to the workspace root.
pub(crate) const TOOLS_PATH: &str = ".config/tools.toml";

/// A tool installed with `cargo install <crate_name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pinned {
    /// The crate, and the table of [`TOOLS_PATH`] that pins it.
    pub(crate) crate_name: &'static str,
    /// The binary in `vendor/.tools/bin`.
    pub(crate) binary: &'static str,
    /// The arguments before `--version` that print `<crate_name> <version>`
    /// (a cargo subcommand's binary wants its subcommand name first).
    pub(crate) version_args: &'static [&'static str],
}

/// cargo-mutants, for `cargo xtask mutants`.
pub(crate) const CARGO_MUTANTS: Pinned = Pinned {
    crate_name: "cargo-mutants",
    binary: "cargo-mutants",
    version_args: &["mutants"],
};

/// jscpd, the clone detector behind tidy's `near-duplicate` rule.
pub(crate) const JSCPD: Pinned = Pinned {
    crate_name: "jscpd",
    binary: "jscpd",
    version_args: &[],
};

/// Every tool setup installs from the pin file.
pub(super) const ALL: &[Pinned] = &[CARGO_MUTANTS, JSCPD];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    version: String,
}

/// The version [`TOOLS_PATH`] pins for `tool`, from its text.
pub(crate) fn pinned_version(text: &str, tool: Pinned) -> anyhow::Result<String> {
    let pins: std::collections::BTreeMap<String, Pin> =
        toml::from_str(text).with_context(|| format!("parsing {TOOLS_PATH}"))?;
    pins.get(tool.crate_name)
        .map(|pin| pin.version.clone())
        .with_context(|| format!("{TOOLS_PATH} has no [{}] version", tool.crate_name))
}

fn version_in(root: &Utf8Path, tool: Pinned) -> anyhow::Result<String> {
    let path = root.join(TOOLS_PATH);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    pinned_version(&text, tool)
}

fn bin(vendor: &Utf8Path, tool: Pinned) -> Utf8PathBuf {
    vendor.join(".tools").join("bin").join(tool.binary)
}

/// The version the binary in `vendor/.tools` reports, or why it reports none.
fn reported(vendor: &Utf8Path, tool: Pinned) -> anyhow::Result<String> {
    let text = exec::output(
        exec::tool(bin(vendor, tool))
            .args(tool.version_args)
            .arg("--version"),
    )?;
    text.split_whitespace()
        .last()
        .map(str::to_owned)
        .with_context(|| format!("`{} --version` printed nothing", tool.binary))
}

/// The path of `tool` in `vendor/.tools`, at the pinned version; an error
/// naming the fix when it is missing or another version.
pub(crate) fn installed(
    root: &Utf8Path,
    vendor: &Utf8Path,
    tool: Pinned,
) -> anyhow::Result<Utf8PathBuf> {
    let wanted = version_in(root, tool)?;
    let path = bin(vendor, tool);
    match reported(vendor, tool) {
        Ok(version) if version == wanted => Ok(path),
        Ok(version) => anyhow::bail!(
            "{path} is {} {version}, but {TOOLS_PATH} pins {wanted}; run `cargo xtask setup --tools`",
            tool.crate_name
        ),
        Err(error) => Err(error).with_context(|| {
            format!(
                "{} {wanted} is not installed at {path}; run `cargo xtask setup --tools`",
                tool.crate_name
            )
        }),
    }
}

/// Installs `tool` into `vendor/.tools` at the pinned version unless it is
/// already there.
pub(super) fn ensure(root: &Utf8Path, vendor: &Utf8Path, tool: Pinned) -> anyhow::Result<Step> {
    let wanted = version_in(root, tool)?;
    // A missing or broken binary reads as "not installed": the install
    // below replaces it, and its own failure is reported.
    if reported(vendor, tool).is_ok_and(|version| version == wanted) {
        return Ok(Step::Satisfied);
    }
    exec::run(
        exec::cargo(root)
            .args([
                "install",
                tool.crate_name,
                "--locked",
                "--version",
                &wanted,
                "--root",
            ])
            .arg(vendor.join(".tools")),
    )?;
    Ok(Step::Done)
}

#[cfg(test)]
mod tests {
    use super::{ALL, CARGO_MUTANTS, TOOLS_PATH, pinned_version};

    #[test]
    fn every_pinned_tool_has_a_version_in_the_pin_file() {
        let root = crate::workspace::root().unwrap();
        let text = std::fs::read_to_string(root.join(TOOLS_PATH)).unwrap();
        for tool in ALL {
            let version = pinned_version(&text, *tool).unwrap();
            assert!(
                version.split('.').count() == 3,
                "{}: {version}",
                tool.crate_name
            );
        }
    }

    #[test]
    fn a_tool_missing_from_the_pin_file_is_an_error_naming_it() {
        let error = pinned_version("[other]\nversion = \"1.0.0\"\n", CARGO_MUTANTS).unwrap_err();
        assert!(
            error.to_string().contains("no [cargo-mutants] version"),
            "{error}"
        );
        assert!(pinned_version("[cargo-mutants]\nversion = 1\n", CARGO_MUTANTS).is_err());
    }
}
