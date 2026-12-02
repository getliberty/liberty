//! Guards that keep [`super`] the one way xtask starts a process.

use std::ffi::OsStr;

use camino::{Utf8Path, Utf8PathBuf};

use super::command::set_by_cargo_run;

/// The test runner starts this test the way `cargo run` starts xtask,
/// with `CARGO_PKG_NAME` and `CARGO_MANIFEST_DIR` set; a cargo started
/// from here must not see them.
#[test]
fn cargo_drops_what_cargo_run_set() {
    let command = super::cargo(Utf8Path::new("."));
    let removed: Vec<&OsStr> = command
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name)
        .collect();
    for name in ["CARGO_PKG_NAME", "CARGO_MANIFEST_DIR"] {
        assert!(std::env::var_os(name).is_some(), "{name} is not set here");
        assert!(removed.contains(&OsStr::new(name)), "{name} reaches cargo");
    }
    assert!(set_by_cargo_run("CARGO_PKG_VERSION_MAJOR"));
    for kept in [
        "CARGO_HOME",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_JOBS",
        "CARGO_INCREMENTAL",
    ] {
        assert!(!set_by_cargo_run(kept), "{kept}");
    }
}

/// The product code (before any `#[cfg(test)]`) of every source file of
/// xtask outside `process/`, with its path.
fn product_sources() -> Vec<(Utf8PathBuf, String)> {
    let src = Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    let mut dirs = vec![src.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in dir.read_dir_utf8().expect("listing xtask/src") {
            let path = entry.expect("listing xtask/src").into_path();
            if path.is_dir() {
                if path != src.join("process") {
                    dirs.push(path);
                }
            } else if path.extension() == Some("rs") && path.file_name() != Some("tests.rs") {
                let text = std::fs::read_to_string(&path).expect("reading a source file");
                let product = text.split("#[cfg(test)]").next().unwrap_or(&text);
                found.push((path, product.to_owned()));
            }
        }
    }
    found
}

/// Whether `text` builds a `Command` itself: `Command::new(` not preceded by
/// an identifier character (`MetadataCommand::new` is another type).
fn builds_command(text: &str) -> bool {
    text.match_indices("Command::new(").any(|(at, _)| {
        !text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

#[test]
fn the_guard_sees_a_command_but_not_a_metadata_command() {
    assert!(builds_command(r#"let c = Command::new("git");"#));
    assert!(builds_command("std::process::Command::new(path)"));
    assert!(!builds_command("MetadataCommand::new()"));
}

/// Every process xtask starts is built in `process/` ([`super::tool`],
/// [`super::git`], [`super::cargo`], [`super::child`]), so it is run, waited
/// for and reported one way; a cargo started any other way would bring
/// back the rebuilds [`super::cargo`] prevents.
#[test]
fn xtask_starts_processes_only_through_process() {
    let found: Vec<String> = product_sources()
        .into_iter()
        .filter(|(_, text)| builds_command(text) || text.contains(r#"var_os("CARGO")"#))
        .map(|(path, _)| path.to_string())
        .collect();
    assert!(
        found.is_empty(),
        "build processes with crate::process::{{tool, git, cargo, child}} instead: {found:?}"
    );
}
