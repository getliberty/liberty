//! Every scaffold kind, applied to a throwaway workspace, leaves tidy with
//! zero errors and rustfmt with nothing to change.

use camino::Utf8Path;

use super::command::scaffold_for_test;
use crate::tidy::git_fixture::Repo;
use crate::tidy::{self, Scope};
use crate::workspace;

const ROOT_MANIFEST: &str = r#"[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100"
license = "MIT"
publish = false

[workspace.metadata.liberty.allowed-deps]

[workspace.dependencies]
thiserror = "2"

[workspace.lints.rust]
unsafe_code = "forbid"
"#;

/// The pinned upstream suites, which tidy requires.
const PINS: &str = "conformance/upstream.toml";

#[test]
fn every_scaffold_kind_is_tidy_clean() {
    let repo = Repo::new("main");
    let root = repo.root();
    let real = workspace::root().unwrap();
    repo.write("Cargo.toml", ROOT_MANIFEST);
    let pins = std::fs::read_to_string(real.join(PINS)).unwrap();
    repo.write(PINS, &pins);
    repo.write(
        "docs/research/x-audit-2026-12-04.md",
        "# X audit\n\n| Id | Sev | Status | Finding | Evidence | Fix | Owner | Effort | Added by |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    let clippy = std::fs::read_to_string(real.join(".clippy.toml")).unwrap();
    repo.write(".clippy.toml", &clippy);
    // Tidy runs the `jscpd` in there (`cargo xtask setup --tools`).
    repo.write(".gitignore", "/vendor\n");
    std::os::unix::fs::symlink(workspace::vendor_dir(&real).unwrap(), root.join("vendor")).unwrap();
    scaffold_for_test(root, "crate", &["core"]);
    repo.commit();

    scaffold_for_test(root, "crate", &["wire", "core"]);
    scaffold_for_test(root, "module", &["wire::query::response"]);
    scaffold_for_test(root, "module", &["wire::codec"]);
    scaffold_for_test(root, "decision", &["use-object-store"]);
    scaffold_for_test(
        root,
        "audit-row",
        &["x-audit-2026-12-04.md", "xtask", "Med", "kill scope"],
    );
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains("core = []\nwire = [\"core\"]"),
        "{manifest}"
    );
    assert!(
        root.join("crates/liberty-wire/src/query/response.rs")
            .is_file()
    );

    let rs: Vec<String> = repo
        .git(&["ls-files", "-co", "--exclude-standard", "*.rs"])
        .lines()
        .map(|path| root.join(path).to_string())
        .collect();
    let rustfmt = crate::process::capture(
        crate::process::tool("rustfmt")
            .args(["--edition", "2024", "--check"])
            .args(&rs),
    )
    .unwrap();
    assert!(
        rustfmt.status.success(),
        "{}",
        String::from_utf8_lossy(&rustfmt.stdout)
    );

    assert_tidy(root);
}

/// Tidy has no error for `root`. No scaffold writes the pins: what tidy says
/// there is which suites this machine has not fetched.
fn assert_tidy(root: &Utf8Path) {
    let findings = tidy::check_scoped(root, Some(&"HEAD".parse().unwrap()), Scope::Full).unwrap();
    let errors: Vec<_> = findings
        .iter()
        .filter(|f| f.is_error() && f.path != PINS)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}
