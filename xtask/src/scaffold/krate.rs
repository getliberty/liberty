//! `new crate <name> --deps a,b`: a crate plus its row in
//! the allowed-deps table of the root `Cargo.toml`.

use anyhow::Context as _;
use camino::Utf8Path;

use super::file::{create, is_name, render};

const MANIFEST: &str = include_str!("templates/crate_manifest.toml.tmpl");
const LIB: &str = include_str!("templates/crate_lib.rs.tmpl");
const ERROR: &str = include_str!("templates/crate_error.rs.tmpl");
const IT_MAIN: &str = include_str!("templates/crate_it_main.rs.tmpl");

/// The allowed-deps table header in the root manifest.
const ALLOWED_DEPS: &str = "[workspace.metadata.liberty.allowed-deps]";

/// Creates `crates/liberty-<name>` depending on the internal crates `deps`
/// (names without the `liberty-` prefix) and registers its allowed edges.
pub(super) fn new_crate(root: &Utf8Path, name: &str, deps: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(
        is_name(name, '-'),
        "crate name `{name}` must be a lowercase noun like `wire` (no `liberty-` prefix)"
    );
    let manifest_path = root.join("Cargo.toml");
    let manifest = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("reading {manifest_path}"))?;
    let with_row = add_allowed_row(&manifest, name, deps)?;

    let dir = root.join("crates").join(format!("liberty-{name}"));
    let dep_lines: Vec<String> = deps
        .iter()
        .map(|dep| format!("liberty-{dep} = {{ path = \"../liberty-{dep}\" }}\n"))
        .collect();
    let dep_lines = dep_lines.concat();
    let values = [("name", name), ("deps", dep_lines.as_str())];
    create(&dir.join("Cargo.toml"), &render(MANIFEST, &values))?;
    create(&dir.join("src/lib.rs"), &render(LIB, &values))?;
    create(&dir.join("src/error.rs"), &render(ERROR, &values))?;
    create(&dir.join("tests/it/main.rs"), &render(IT_MAIN, &values))?;
    std::fs::write(&manifest_path, with_row).with_context(|| format!("writing {manifest_path}"))
}

/// `manifest` with `name = [deps]` appended to the allowed-deps table; every
/// dep must already have a row.
fn add_allowed_row(manifest: &str, name: &str, deps: &[String]) -> anyhow::Result<String> {
    let lines: Vec<&str> = manifest.lines().collect();
    let header = lines
        .iter()
        .position(|l| l.trim() == ALLOWED_DEPS)
        .with_context(|| format!("the root Cargo.toml has no {ALLOWED_DEPS} table"))?;
    let end = lines[header + 1..]
        .iter()
        .position(|l| l.trim().is_empty() || l.starts_with('['))
        .map_or(lines.len(), |i| header + 1 + i);
    let rows: Vec<&str> = lines[header + 1..end]
        .iter()
        .filter_map(|l| l.split_once('=').map(|(key, _)| key.trim()))
        .collect();
    anyhow::ensure!(
        !rows.contains(&name),
        "`{name}` already has an allowed-deps row"
    );
    if let Some(unknown) = deps.iter().find(|d| !rows.contains(&d.as_str())) {
        anyhow::bail!(
            "unknown internal crate `{unknown}`; known: [{}]",
            rows.join(", ")
        );
    }
    let quoted: Vec<String> = deps.iter().map(|d| format!("\"{d}\"")).collect();
    let row = format!("{name} = [{}]", quoted.join(", "));
    let mut out: Vec<&str> = lines[..end].to_vec();
    out.push(&row);
    out.extend(&lines[end..]);
    Ok(out.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::add_allowed_row;

    const ROOT: &str = "[workspace]\n\n[workspace.metadata.liberty.allowed-deps]\ncore = []\n\n[workspace.dependencies]\n";

    #[test]
    fn appends_a_row_to_the_allowed_deps_table() {
        let out = add_allowed_row(ROOT, "wire", &["core".to_owned()]).unwrap();
        assert!(
            out.contains("core = []\nwire = [\"core\"]\n\n[workspace.dependencies]"),
            "{out}"
        );
    }

    #[test]
    fn rejects_unknown_deps_and_existing_rows() {
        assert!(add_allowed_row(ROOT, "wire", &["nope".to_owned()]).is_err());
        assert!(add_allowed_row(ROOT, "core", &[]).is_err());
    }
}
