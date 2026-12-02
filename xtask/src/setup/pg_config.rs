//! Whether the running dev PostgreSQL runs with `deploy/dev/postgres.conf`.
//!
//! The file only takes effect in a container created with it (compose
//! mounts it as `config_file`), and `ALTER SYSTEM` values in the data
//! directory's `postgresql.auto.conf` win over it. Neither is fixed here:
//! recreating a container or resetting a setting is the owner's call. So
//! `setup` and `dev` compare every setting of the file with the server's
//! (`current_setting`, which prints values the way the file writes them)
//! and report each difference with where the running value comes from and
//! the command that applies the file.

use std::io::Write;
use std::process::Command;

use anyhow::{Context as _, bail};
use camino::Utf8Path;

use crate::process as exec;

/// The configuration file, relative to the workspace root.
pub(super) const POSTGRES_CONF: &str = "deploy/dev/postgres.conf";

/// The file `ALTER SYSTEM` writes, in the data directory.
const AUTO_CONF: &str = "postgresql.auto.conf";

/// One setting the server runs with a value other than the file's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Drift {
    pub name: String,
    /// The value `postgres.conf` sets.
    pub want: String,
    /// The running value; `None` when the server does not know the setting
    /// (its library is not loaded).
    pub have: Option<String>,
    /// The file the running value comes from; empty for a built-in default
    /// or a command-line value.
    pub source: String,
}

impl Drift {
    fn set_by_alter_system(&self) -> bool {
        self.source.ends_with(AUTO_CONF)
    }
}

/// The `name = value` settings of a `postgresql.conf` text, in order.
/// Values lose their single quotes; comments and blank lines are skipped.
pub(super) fn settings(text: &str) -> anyhow::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split_once('#').map_or(raw, |(before, _)| before).trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            bail!(
                "{POSTGRES_CONF}:{}: expected `name = value`, got {raw:?}",
                index + 1
            );
        };
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'.')
        {
            bail!(
                "{POSTGRES_CONF}:{}: {name:?} is not a setting name",
                index + 1
            );
        }
        let value = value.trim();
        // A quoted value loses its quotes; numbers and words are unquoted.
        let value = match value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
            Some(inner) => inner,
            None => value,
        };
        out.push((name.to_owned(), value.to_owned()));
    }
    Ok(out)
}

/// The query reading `(name, value, source file)` of each setting, one
/// tab-separated row each. Names are inlined: [`settings`] admits only
/// `[a-z_.]` names, so they need no escaping.
fn query(wanted: &[(String, String)]) -> String {
    let names: Vec<String> = wanted.iter().map(|(name, _)| format!("'{name}'")).collect();
    format!(
        "SELECT n, coalesce(current_setting(n, true), '<unknown>'), coalesce(s.sourcefile, '') \
         FROM unnest(ARRAY[{}]::text[]) AS n LEFT JOIN pg_settings s ON s.name = n",
        names.join(",")
    )
}

/// Compares `wanted` with the rows of [`query`].
pub(super) fn drift(wanted: &[(String, String)], rows: &str) -> anyhow::Result<Vec<Drift>> {
    let mut out = Vec::new();
    for row in rows.lines().filter(|line| !line.is_empty()) {
        let mut cells = row.split('\t');
        let (Some(name), Some(have), Some(source)) = (cells.next(), cells.next(), cells.next())
        else {
            bail!("unexpected row from the PostgreSQL settings query: {row:?}");
        };
        let Some((_, want)) = wanted.iter().find(|(wanted, _)| wanted == name) else {
            bail!("the settings query returned {name:?}, which {POSTGRES_CONF} does not set");
        };
        if have != want {
            out.push(Drift {
                name: name.to_owned(),
                want: want.clone(),
                have: (have != "<unknown>").then(|| have.to_owned()),
                source: source.to_owned(),
            });
        }
    }
    Ok(out)
}

/// Reads the running settings through `psql` (the `postgres` service of
/// `compose`, connecting as `user` to `database`) and returns the drift.
pub(super) fn check(root: &Utf8Path, mut psql: Command) -> anyhow::Result<Vec<Drift>> {
    let path = root.join(POSTGRES_CONF);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let wanted = settings(&text)?;
    let rows = exec::output(psql.args(["-AtX", "-F", "\t", "-c", &query(&wanted)]))
        .context("reading the running PostgreSQL settings")?;
    drift(&wanted, &rows)
}

/// Writes the drift for a person: each setting, then what applies the file.
pub(super) fn report(out: &mut impl Write, drift: &[Drift]) -> anyhow::Result<()> {
    if drift.is_empty() {
        return Ok(());
    }
    writeln!(
        out,
        "warning: the dev PostgreSQL does not run with {POSTGRES_CONF}:"
    )?;
    for item in drift {
        let have = item
            .have
            .as_deref()
            .unwrap_or("(unknown: its library is not loaded)");
        let from = if item.source.is_empty() {
            String::new()
        } else {
            format!(" (from {})", item.source)
        };
        writeln!(
            out,
            "  {}: the file sets {}, the server runs {have}{from}",
            item.name, item.want
        )?;
    }
    if drift.iter().any(|item| !item.set_by_alter_system()) {
        writeln!(
            out,
            "  apply the file by recreating the container (the data volume stays): \
             cargo xtask setup --recreate-postgres"
        )?;
    }
    let reset: Vec<&str> = drift
        .iter()
        .filter(|d| d.set_by_alter_system())
        .map(|d| d.name.as_str())
        .collect();
    if !reset.is_empty() {
        writeln!(
            out,
            "  {AUTO_CONF} (ALTER SYSTEM) overrides the file for {}; after review, \
             `ALTER SYSTEM RESET <name>` and a restart remove each override",
            reset.join(", ")
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONF: &str = "# c\nshared_buffers = '512MB'  # why\n\nmax_connections = 100\nauto_explain.log_min_duration = '250ms'\n";

    fn wanted() -> Vec<(String, String)> {
        settings(CONF).expect("parses")
    }

    #[test]
    fn settings_drop_quotes_and_comments() {
        let names: Vec<_> = wanted()
            .into_iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect();
        assert_eq!(
            names,
            [
                "shared_buffers=512MB",
                "max_connections=100",
                "auto_explain.log_min_duration=250ms"
            ]
        );
        assert!(settings("no equals sign").is_err());
        assert!(settings("Bad-Name = 1").is_err());
        assert!(
            settings("x = 1; DROP TABLE t").is_ok(),
            "values are never inlined into SQL"
        );
    }

    #[test]
    fn the_query_inlines_only_checked_names() {
        let sql = query(&wanted());
        assert!(
            sql.contains(
                "ARRAY['shared_buffers','max_connections','auto_explain.log_min_duration']"
            ),
            "{sql}"
        );
    }

    #[test]
    fn drift_lists_each_difference_with_its_source() {
        let rows = "shared_buffers\t2GB\t/d/postgresql.auto.conf\nmax_connections\t100\t\nauto_explain.log_min_duration\t<unknown>\t\n";
        let drift = drift(&wanted(), rows).expect("rows parse");
        assert_eq!(drift.len(), 2);
        assert_eq!(drift[0].have.as_deref(), Some("2GB"));
        assert!(drift[0].set_by_alter_system());
        assert_eq!(drift[1].have, None);
        let mut out = Vec::new();
        report(&mut out, &drift).expect("writes");
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("shared_buffers: the file sets 512MB, the server runs 2GB"),
            "{text}"
        );
        assert!(
            text.contains("cargo xtask setup --recreate-postgres"),
            "{text}"
        );
        assert!(text.contains("ALTER SYSTEM RESET"), "{text}");
    }

    #[test]
    fn no_drift_reports_nothing_and_bad_rows_fail() {
        let same = "shared_buffers\t512MB\t/etc/postgresql/postgresql.conf\n";
        assert_eq!(drift(&wanted(), same).expect("parses"), []);
        let mut out = Vec::new();
        report(&mut out, &[]).expect("writes");
        assert_eq!(out, b"");
        assert!(drift(&wanted(), "only-one-cell").is_err());
        assert!(drift(&wanted(), "other\t1\t\n").is_err());
    }

    #[test]
    fn the_shipped_file_parses() {
        let text = include_str!("../../../deploy/dev/postgres.conf");
        let parsed = settings(text).expect("deploy/dev/postgres.conf parses");
        assert!(
            parsed
                .iter()
                .any(|(name, value)| name == "wal_compression" && value == "lz4")
        );
    }
}
