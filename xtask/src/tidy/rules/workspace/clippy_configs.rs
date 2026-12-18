//! `clippy-config`: per-crate clippy configuration, one mechanism: a member marked
//! `[package.metadata.liberty] io-free = true` has a `.clippy.toml` that is
//! exactly the root `.clippy.toml` followed by [`IO_FREE_TEMPLATE`]; no other
//! member has one. (Clippy reads only the nearest config file, so the root
//! settings must be repeated.)

use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::{Metadata, Package};

use crate::tidy::model::{Files, Model};
use crate::tidy::rules::{Reach, Requires, TidyRule};
use crate::tidy::{Finding, Rule};

/// The I/O-free block appended to the root config.
const IO_FREE_TEMPLATE: &str = include_str!("io_free.clippy.toml");

const CONFIG: &str = ".clippy.toml";

/// Where [`IO_FREE_TEMPLATE`] lives, for messages.
const TEMPLATE_PATH: &str = "xtask/src/tidy/rules/workspace/io_free.clippy.toml";

/// Whether `package` declares `[package.metadata.liberty] io-free = true`.
pub(in crate::tidy::rules) fn is_marked_io_free(package: &Package) -> bool {
    package.metadata["liberty"]["io-free"].as_bool() == Some(true)
}

/// One member as this rule sees it.
#[derive(Debug)]
struct Member {
    /// The crate directory, relative to the workspace root.
    dir: Utf8PathBuf,
    io_free: bool,
    /// Its `.clippy.toml`, if present.
    config: Option<String>,
}

/// Checks every workspace member's `.clippy.toml`, read through the model's
/// `files` (rooted at `root`).
fn check_clippy_configs(
    root: &Utf8Path,
    files: &Files,
    meta: &Metadata,
) -> anyhow::Result<Vec<Finding>> {
    let root_config = files.required(Utf8Path::new(CONFIG))?;
    let mut members = Vec::new();
    for package in meta.workspace_packages() {
        let Some(dir) = package.manifest_path.parent() else {
            continue;
        };
        // A member outside the root keeps its absolute path, which the
        // model's files read unchanged.
        let dir = dir.strip_prefix(root).unwrap_or(dir).to_path_buf();
        let config = files.text(&dir.join(CONFIG))?.map(|text| text.to_string());
        members.push(Member {
            dir,
            io_free: is_marked_io_free(package),
            config,
        });
    }
    Ok(check_members(&root_config, &members))
}

fn check_members(root_config: &str, members: &[Member]) -> Vec<Finding> {
    let expected = format!("{root_config}{IO_FREE_TEMPLATE}");
    let mut findings = Vec::new();
    for member in members {
        // The root package's config is the root config itself.
        if member.dir.as_str().is_empty() {
            continue;
        }
        let path = member.dir.join(CONFIG);
        let problem = match (&member.config, member.io_free) {
            (Some(config), true) if *config == expected => continue,
            (None, false) => continue,
            (Some(_), true) => {
                format!("differs from the root `{CONFIG}` followed by {TEMPLATE_PATH}")
            }
            (None, true) => format!(
                "is missing: an I/O-free crate needs the root `{CONFIG}` followed by {TEMPLATE_PATH}"
            ),
            (Some(_), false) => {
                "is only for crates marked `[package.metadata.liberty] io-free = true`".to_owned()
            }
        };
        findings.push(Finding::error(
            path,
            Rule::ClippyConfig,
            format!("{CONFIG} {problem}"),
        ));
    }
    findings
}

/// `clippy-config`.
pub(crate) struct ClippyConfigs;

impl TidyRule for ClippyConfigs {
    fn id(&self) -> &'static str {
        "clippy-config"
    }

    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn description(&self) -> &'static str {
        "member .clippy.toml files are the root config plus the I/O-free template where marked"
    }

    fn requires(&self) -> Requires {
        Requires::CargoMetadata
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        check_clippy_configs(&model.root, &model.files, &model.cargo()?.metadata)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "allow-dbg-in-tests = true\n";

    fn member(io_free: bool, config: Option<&str>) -> Member {
        Member {
            dir: "crates/liberty-core".into(),
            io_free,
            config: config.map(str::to_owned),
        }
    }

    fn messages(members: &[Member]) -> Vec<String> {
        check_members(ROOT, members)
            .into_iter()
            .map(|finding| finding.message)
            .collect()
    }

    #[test]
    fn io_free_crate_with_the_exact_config_passes() {
        let expected = format!("{ROOT}{IO_FREE_TEMPLATE}");
        assert_eq!(
            messages(&[member(true, Some(&expected))]),
            Vec::<String>::new()
        );
        assert_eq!(messages(&[member(false, None)]), Vec::<String>::new());
    }

    #[test]
    fn io_free_crate_with_a_drifted_config_fails() {
        let drifted = format!("{ROOT}{IO_FREE_TEMPLATE}extra = 1\n");
        let found = messages(&[member(true, Some(&drifted))]);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("differs"), "{found:?}");
    }

    #[test]
    fn io_free_crate_without_a_config_fails() {
        let found = messages(&[member(true, None)]);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("missing"), "{found:?}");
    }

    #[test]
    fn other_crates_may_not_have_a_config() {
        let found = messages(&[member(false, Some(ROOT))]);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("only for crates marked"), "{found:?}");
    }

    #[test]
    fn the_template_disallows_io() {
        for needle in ["std::fs::File", "std::net::TcpStream", "SystemTime::now"] {
            assert!(IO_FREE_TEMPLATE.contains(needle), "{needle}");
        }
    }
}
