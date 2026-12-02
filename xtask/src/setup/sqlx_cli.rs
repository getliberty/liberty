//! sqlx-cli in `vendor/.tools`, at the version of the `sqlx` crate in
//! `Cargo.lock` (its one home): `cargo sqlx prepare --workspace` writes the
//! offline query data in `.sqlx/` that builds without a database use.

use anyhow::Context as _;
use camino::Utf8Path;

use super::command::Step;
use crate::process as exec;

/// The locked version of the `sqlx` crate.
fn locked_sqlx_version(root: &Utf8Path) -> anyhow::Result<String> {
    #[derive(serde::Deserialize)]
    struct Lock {
        package: Vec<Package>,
    }
    #[derive(serde::Deserialize)]
    struct Package {
        name: String,
        version: String,
    }
    let path = root.join("Cargo.lock");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let lock: Lock = toml::from_str(&text).with_context(|| format!("parsing {path}"))?;
    lock.package
        .into_iter()
        .find(|package| package.name == "sqlx")
        .map(|package| package.version)
        .context("Cargo.lock has no sqlx package")
}

/// Installs sqlx-cli (Postgres and rustls only) into `vendor/.tools`
/// unless the locked version is already there.
pub(super) fn ensure(root: &Utf8Path, vendor: &Utf8Path) -> anyhow::Result<Step> {
    let wanted = locked_sqlx_version(root)?;
    let tools = vendor.join(".tools");
    let installed =
        exec::output(crate::process::tool(tools.join("bin").join("sqlx")).arg("--version"));
    // A missing or broken binary reads as "not installed": the install
    // below replaces it, and its own failure is reported.
    if installed.is_ok_and(|version| version.split_whitespace().last() == Some(wanted.as_str())) {
        return Ok(Step::Satisfied);
    }
    exec::run(
        crate::process::cargo(root)
            .args(["install", "sqlx-cli", "--locked", "--no-default-features"])
            .args([
                "--features",
                "rustls,postgres",
                "--version",
                &wanted,
                "--root",
            ])
            .arg(&tools),
    )?;
    Ok(Step::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace;

    #[test]
    fn the_workspace_locks_one_sqlx_version() {
        let version = locked_sqlx_version(&workspace::root().unwrap()).unwrap();
        assert!(version.starts_with("0."), "{version}");
    }
}
