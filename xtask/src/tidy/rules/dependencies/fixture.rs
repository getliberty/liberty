//! Throwaway workspaces for the dependency-rule tests.

use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::Metadata;
use tempfile::TempDir;

use crate::workspace;

/// A workspace of `(crate name, body after [dependencies])` members, each
/// inheriting the workspace lints, with the real root's `[workspace.metadata]`.
/// The real `dep-rule-exempt` keeps only the names among `crates`. A crate
/// the list keeps is binary-only, as is one named `*-spike`; any other is a library.
pub(super) fn workspace(crates: &[(&str, &str)]) -> (TempDir, Metadata) {
    let root = workspace::root().unwrap();
    let manifest: toml::Table =
        toml::from_str(&std::fs::read_to_string(root.join("Cargo.toml")).unwrap()).unwrap();
    let mut real = manifest["workspace"]["metadata"].clone();
    let liberty = real["liberty"].as_table_mut().unwrap();
    let exempt: Vec<toml::Value> = liberty["dep-rule-exempt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|name| crates.iter().any(|(c, _)| name.as_str() == Some(c)))
        .cloned()
        .collect();
    let exempt_names: Vec<String> = exempt
        .iter()
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect();
    liberty.insert("dep-rule-exempt".into(), exempt.into());
    let mut metadata = toml::Table::new();
    metadata.insert("metadata".into(), real);
    let mut wrapper = toml::Table::new();
    wrapper.insert("workspace".into(), metadata.into());
    let binary_only: Vec<&str> = exempt_names.iter().map(String::as_str).collect();
    build(&toml::to_string(&wrapper).unwrap(), crates, &binary_only)
}

/// Like [`workspace`], with `extra` (e.g. a `[workspace.metadata]` table)
/// appended to the root manifest.
pub(super) fn workspace_with_metadata(extra: &str, crates: &[(&str, &str)]) -> (TempDir, Metadata) {
    build(extra, crates, &[])
}

/// [`workspace_with_metadata`] with `binary_only` crates given a `main.rs`.
fn build(extra: &str, crates: &[(&str, &str)], binary_only: &[&str]) -> (TempDir, Metadata) {
    let dir = TempDir::new().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n{extra}"
        ),
    )
    .unwrap();
    for (name, deps) in crates {
        let krate = root.join("crates").join(name);
        std::fs::create_dir_all(krate.join("src")).unwrap();
        let target = if name.ends_with("-spike") || binary_only.contains(name) {
            "src/main.rs"
        } else {
            "src/lib.rs"
        };
        std::fs::write(krate.join(target), "fn main() {}\n").unwrap();
        std::fs::write(
            krate.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lints]\nworkspace = true\n\n[dependencies]\n{deps}\n"
            ),
        )
        .unwrap();
    }
    let metadata = workspace::metadata(root).unwrap();
    (dir, metadata)
}

/// The parsed member manifests of `metadata`.
pub(super) fn manifests(metadata: &Metadata) -> Vec<(Utf8PathBuf, toml::Table)> {
    metadata
        .workspace_packages()
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p.manifest_path).unwrap();
            (p.manifest_path.clone(), toml::from_str(&text).unwrap())
        })
        .collect()
}
