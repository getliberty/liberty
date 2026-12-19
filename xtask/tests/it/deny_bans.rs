//! `.config/deny.toml`'s OpenTelemetry bans (`verify` lint's `deny` step)
//! refuse a library crate that depends on OpenTelemetry and admit the
//! crates the architecture invariant names. Each case builds a throwaway
//! workspace of path crates (a stub `opentelemetry` among them), so the
//! check needs no registry or network.

use std::fmt::Write as _;
use std::process::Command;

use camino::{Utf8Path, Utf8PathBuf};

fn workspace() -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

/// Writes a package `name` (version `version`) depending on `deps` (path
/// crates beside it) under `root`.
fn package(root: &Utf8Path, name: &str, version: &str, deps: &[&str]) {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n"
    );
    for dep in deps {
        writeln!(manifest, "{dep} = {{ path = \"../{dep}\" }}").unwrap();
    }
    std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
}

/// Runs the workspace's real deny config's `bans` check over a workspace of
/// a stub `opentelemetry` and `dependents` (each depending on it): its exit
/// status and its report.
fn deny_bans(dependents: &[&str]) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    package(root, "opentelemetry", "0.33.1", &[]);
    let mut members = vec!["\"opentelemetry\"".to_owned()];
    for name in dependents {
        package(root, name, "0.0.0", &["opentelemetry"]);
        members.push(format!("\"{name}\""));
    }
    let manifest = format!(
        "[workspace]\nresolver = \"3\"\nmembers = [{}]\n",
        members.join(", ")
    );
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["deny", "--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .arg("--config")
        .arg(workspace().join(".config/deny.toml"))
        .args(["--log-level", "error", "--color", "never", "check", "bans"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status.success(), report)
}

#[test]
fn a_library_crate_on_opentelemetry_fails_deny() {
    let (passed, report) = deny_bans(&["liberty-otel", "liberty-api"]);
    assert!(!passed, "the ban let liberty-api through:\n{report}");
    assert!(report.contains("banned"), "{report}");
    assert!(report.contains("liberty-api"), "{report}");
}

#[test]
fn the_named_holders_pass_deny() {
    let (passed, report) = deny_bans(&["liberty-otel", "liberty-server", "xtask"]);
    assert!(passed, "the ban refused a named holder:\n{report}");
}
