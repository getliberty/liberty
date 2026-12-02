//! `cargo xtask env`: prints the dev environment as shell exports, for
//! `eval "$(cargo xtask env)"`.

use std::io::Write as _;

use super::{DevEnv, check_cargo_env, secrets};
use crate::workspace;

/// Arguments of `cargo xtask env`.
#[derive(Debug, clap::Args)]
pub struct Args {}

pub fn run(Args {}: Args) -> anyhow::Result<()> {
    let env = DevEnv::load()?;
    let root = workspace::root()?;
    check_cargo_env(&root)?;
    let password = secrets::load()?;
    let mut out = std::io::stdout().lock();
    for (key, value) in env.shell_env(&password) {
        writeln!(out, "{}", export(key, &value)?)?;
    }
    Ok(())
}

/// `export KEY='value'`; a value holding `'` cannot be quoted this way.
fn export(key: &str, value: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        !value.contains('\''),
        "{key} holds a single quote, which `cargo xtask env` cannot quote: {value}"
    );
    Ok(format!("export {key}='{value}'"))
}

#[cfg(test)]
mod tests {
    use super::export;

    #[test]
    fn exports_are_single_quoted() {
        assert_eq!(
            export("A", "postgres://u:p@h:1/d").expect("quotable"),
            "export A='postgres://u:p@h:1/d'"
        );
        assert!(export("A", "it's").is_err());
    }
}
