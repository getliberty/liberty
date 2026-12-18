//! The workspace-inheritance rules for member manifests: external dependencies
//! declared once in the root, internal ones by `path`, lints inherited.

use std::collections::BTreeSet;

use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::Metadata;

use crate::tidy::{Finding, Rule};

/// The only packages that may depend on `anyhow` outside dev-dependencies
/// (binaries and tooling); libraries return their own `thiserror` errors.
/// Packages under `benches/` may too.
const ANYHOW_PACKAGES: &[&str] = &["liberty-server", "xtask"];

/// The manifest sections that declare dependencies.
const DEPENDENCY_SECTIONS: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];

/// The sections whose dependencies the built code uses (not its tests).
const BUILD_SECTIONS: &[&str] = &["dependencies", "build-dependencies"];

/// `path` relative to the workspace root, for findings.
pub(super) fn relative(meta: &Metadata, path: &Utf8Path) -> Utf8PathBuf {
    path.strip_prefix(&meta.workspace_root)
        .unwrap_or(path)
        .to_path_buf()
}

/// Checks that every external dependency is inherited from
/// `[workspace.dependencies]`, every internal one is given by `path` only, and
/// every member has `[lints] workspace = true`.
pub(super) fn check_workspace_deps(
    meta: &Metadata,
    manifests: &[(Utf8PathBuf, toml::Table)],
) -> Vec<Finding> {
    let members: BTreeSet<&str> = meta
        .workspace_packages()
        .into_iter()
        .map(|p| p.name.as_ref())
        .collect();
    let mut errors = Vec::new();
    for (path, manifest) in manifests {
        let path = relative(meta, path);
        if !inherits(manifest.get("lints")) {
            errors.push(Finding::error(
                &path,
                Rule::WorkspaceLints,
                "add `[lints] workspace = true` so the workspace lints apply",
            ));
        }
        if uses_anyhow(manifest) && !may_use_anyhow(manifest, &path) {
            errors.push(Finding::error(
                &path,
                Rule::AnyhowScope,
                format!(
                    "`anyhow` is only for [{}] and benches/; return the crate's `thiserror` `Error` instead",
                    ANYHOW_PACKAGES.join(", ")
                ),
            ));
        }
        for (key, spec) in dependency_entries(manifest, DEPENDENCY_SECTIONS) {
            let table = spec.as_table();
            let package = table
                .and_then(|t| t.get("package"))
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            let has = |field: &str| table.is_some_and(|t| t.contains_key(field));
            let problem = if members.contains(package) {
                (!has("path") || has("version") || has("workspace"))
                    .then(|| format!("internal dependency `{key}` must be given by `path` only"))
            } else {
                (!inherits(Some(spec))).then(|| {
                    format!(
                        "external dependency `{key}` must be `{key}.workspace = true`, declared once in the root `[workspace.dependencies]`"
                    )
                })
            };
            if let Some(message) = problem {
                errors.push(Finding::error(&path, Rule::WorkspaceDependency, message));
            }
        }
    }
    errors
}

/// Whether `anyhow` is a normal or build dependency (any target).
fn uses_anyhow(manifest: &toml::Table) -> bool {
    dependency_entries(manifest, BUILD_SECTIONS).any(|(name, _)| name == "anyhow")
}

fn may_use_anyhow(manifest: &toml::Table, path: &Utf8Path) -> bool {
    let name = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .unwrap_or_default();
    ANYHOW_PACKAGES.contains(&name) || path.starts_with("benches")
}

/// Whether `value` is a table with `workspace = true`.
fn inherits(value: Option<&toml::Value>) -> bool {
    value
        .and_then(toml::Value::as_table)
        .and_then(|t| t.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true)
}

/// Every `(name, spec)` in the dependency `sections`, including
/// `[target.*.…]`.
fn dependency_entries<'a>(
    manifest: &'a toml::Table,
    sections: &'static [&'static str],
) -> impl Iterator<Item = (&'a str, &'a toml::Value)> {
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values().filter_map(toml::Value::as_table));
    std::iter::once(manifest)
        .chain(targets)
        .flat_map(|table| {
            sections
                .iter()
                .filter_map(|section| table.get(*section).and_then(toml::Value::as_table))
        })
        .flat_map(|deps| deps.iter().map(|(k, v)| (k.as_str(), v)))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{manifests, workspace};
    use super::check_workspace_deps;
    use crate::tidy::Rule;

    #[test]
    fn rejects_non_workspace_external_dep() {
        let (_dir, metadata) = workspace(&[("liberty-core", "serde = \"1\"")]);
        let errors = check_workspace_deps(&metadata, &manifests(&metadata));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].rule, Rule::WorkspaceDependency);
        assert!(errors[0].message.contains("serde"), "{errors:?}");
    }

    #[test]
    fn accepts_workspace_external_and_path_internal_deps() {
        let (_dir, metadata) = workspace(&[
            ("liberty-core", ""),
            (
                "liberty-api",
                "liberty-core = { path = \"../liberty-core\" }",
            ),
        ]);
        let mut manifests = manifests(&metadata);
        let mut deps = manifests[0].1["dependencies"].as_table().cloned().unwrap();
        deps.insert(
            "serde".into(),
            toml::Value::Table(toml::toml! { workspace = true }),
        );
        manifests[0].1.insert("dependencies".into(), deps.into());
        assert_eq!(check_workspace_deps(&metadata, &manifests), vec![]);
    }

    #[test]
    fn anyhow_only_in_binaries_and_tooling() {
        let anyhow = "anyhow = \"1\"";
        let (_dir, metadata) = workspace(&[("liberty-core", anyhow), ("liberty-server", anyhow)]);
        let scope = |metadata| {
            check_workspace_deps(metadata, &manifests(metadata))
                .into_iter()
                .filter(|e| e.rule == Rule::AnyhowScope)
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(scope(&metadata), ["crates/liberty-core/Cargo.toml"]);

        let dev_only = "\n[dev-dependencies]\nanyhow = \"1\"";
        let (_dir, metadata) = workspace(&[("liberty-core", dev_only)]);
        assert_eq!(scope(&metadata), Vec::<String>::new());

        let unix_build = "\n[target.'cfg(unix)'.build-dependencies]\nanyhow = \"1\"";
        let (_dir, metadata) = workspace(&[("liberty-core", unix_build)]);
        assert_eq!(scope(&metadata), ["crates/liberty-core/Cargo.toml"]);
    }

    #[test]
    fn rejects_member_without_workspace_lints() {
        let (_dir, metadata) = workspace(&[("liberty-core", "")]);
        let mut manifests = manifests(&metadata);
        manifests[0].1.remove("lints");
        let errors = check_workspace_deps(&metadata, &manifests);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].rule, Rule::WorkspaceLints);
    }
}
