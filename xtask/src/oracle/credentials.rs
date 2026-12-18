//! The dev project the recorder talks to: `.secrets/sanity-oracle.env`
//! (gitignored, owner-only), `KEY=value` lines. `Debug` never prints a value.

use anyhow::Context as _;
use camino::Utf8Path;

use super::normalize::Secret;
use crate::fs::read_private_file;

/// The file, relative to the workspace root.
pub(crate) const FILE: &str = ".secrets/sanity-oracle.env";

const ORG_ID: &str = "SANITY_ORACLE_ORG_ID";
const PROJECT_ID: &str = "SANITY_ORACLE_PROJECT_ID";
const TOKEN: &str = "SANITY_ORACLE_TOKEN";

pub(crate) struct Credentials {
    pub(crate) org_id: String,
    pub(crate) project_id: String,
    pub(crate) token: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(..)")
    }
}

impl Credentials {
    /// The secrets every fixture is checked against.
    pub(crate) fn secrets(&self) -> Vec<(Secret, String)> {
        vec![
            (Secret::OrgId, self.org_id.clone()),
            (Secret::ProjectId, self.project_id.clone()),
            (Secret::Token, self.token.clone()),
        ]
    }
}

/// Reads `path`; an error that says what to create when the file or a
/// variable is missing.
pub(crate) fn load(path: &Utf8Path) -> anyhow::Result<Credentials> {
    let missing = format!(
        "create it (mode 600) with the lines {ORG_ID}=…, {PROJECT_ID}=… and {TOKEN}=… \
         of the owner's dev project"
    );
    let text = read_private_file(path, &missing)?;
    parse(&text).with_context(|| format!("in {path}"))
}

fn parse(text: &str) -> anyhow::Result<Credentials> {
    let value = |name: &str| -> anyhow::Result<String> {
        text.lines()
            .filter_map(|line| line.trim().split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, value)| value.trim().trim_matches('"').to_owned())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("{name} is missing: add the line {name}=…"))
    };
    Ok(Credentials {
        org_id: value(ORG_ID)?,
        project_id: value(PROJECT_ID)?,
        token: value(TOKEN)?,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_missing_variable_names_the_line_to_add() {
        let error = parse("# comment\nSANITY_ORACLE_ORG_ID=o1\nSANITY_ORACLE_TOKEN=t\n")
            .expect_err("no project id");
        assert!(
            error.to_string().contains("SANITY_ORACLE_PROJECT_ID=…"),
            "{error}"
        );
        let full = parse(
            "SANITY_ORACLE_ORG_ID=o1\nSANITY_ORACLE_PROJECT_ID=\"p1\"\nSANITY_ORACLE_TOKEN=t\n",
        )
        .expect("parses");
        assert_eq!(
            (full.org_id.as_str(), full.project_id.as_str()),
            ("o1", "p1")
        );
        assert_eq!(format!("{full:?}"), "Credentials(..)");
    }
}
