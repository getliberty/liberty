//! `cargo xtask new <kind> …`: scaffolds, then runs tidy on the result and
//! fails on any error, printing what to fix.

use std::io::Write as _;

use camino::Utf8Path;

use super::audit_row::new_audit_row;
use super::decision::new_decision;
use super::krate::new_crate;
use super::module::new_module;
use crate::tidy::{self, Scope};
use crate::workspace;

/// Arguments of `cargo xtask new`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    kind: Kind,
}

#[derive(Debug, clap::Subcommand)]
enum Kind {
    /// A product crate `crates/liberty-<name>` with its allowed-deps row.
    Crate {
        /// The crate's noun, without `liberty-`, e.g. `wire`.
        name: String,
        /// Internal crates it may depend on, e.g. `--deps core,groq`.
        #[arg(long, value_delimiter = ',')]
        deps: Vec<String>,
    },
    /// A module file declared in its parent table of contents.
    Module {
        /// `<crate>::<area>::<name>`, e.g. `groq::value::key`.
        path: String,
    },
    /// A decision file, `docs/decisions/<date>-<slug>.md`.
    Decision {
        /// Kebab-case title, e.g. `use-object-store`.
        slug: String,
    },
    /// A row of an audit doc, with a unique `<area>/<slug>` id.
    AuditRow {
        /// The audit doc in `docs/research/`, e.g. `agentic-setup-audit-2026-12-04.md`.
        #[arg(long)]
        doc: String,
        /// The id's area: a crate short name, `xtask`, `docs`, `cross`, …
        #[arg(long)]
        area: String,
        /// `Critical`, `High`, `Med` or `Low`.
        #[arg(long)]
        sev: String,
        /// 2 to 4 words naming the problem; slugified into the id.
        title: String,
    },
}

pub fn run(Args { kind }: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    scaffold(&root, kind, &today())?;
    let errors: Vec<_> = tidy::check_scoped(&root, None, Scope::Full)?
        .into_iter()
        .filter(tidy::Finding::is_error)
        .collect();
    let mut out = std::io::stdout().lock();
    for error in &errors {
        writeln!(out, "{error}")?;
    }
    anyhow::ensure!(
        errors.is_empty(),
        "tidy found {} violation(s) after scaffolding; fix them",
        errors.len()
    );
    Ok(())
}

/// Scaffolds `kind`, then regenerates the snapshots tidy owns (a new
/// crate's `public-api.txt`).
fn scaffold(root: &Utf8Path, kind: Kind, date: &str) -> anyhow::Result<()> {
    scaffold_kind(root, kind, date)?;
    let mut out = std::io::stdout().lock();
    for path in tidy::regenerate(root)? {
        writeln!(out, "generated {path}")?;
    }
    Ok(())
}

fn scaffold_kind(root: &Utf8Path, kind: Kind, date: &str) -> anyhow::Result<()> {
    match kind {
        Kind::Crate { name, deps } => new_crate(root, &name, &deps),
        Kind::Module { path } => new_module(root, &path),
        Kind::Decision { slug } => {
            let path = new_decision(root, &slug, date)?;
            writeln!(std::io::stdout().lock(), "created {path}")?;
            Ok(())
        }
        Kind::AuditRow {
            doc,
            area,
            sev,
            title,
        } => new_audit_row(root, &doc, &area, &sev, &title).map(drop),
    }
}

/// Today's date (UTC) as `YYYY-MM-DD`.
fn today() -> String {
    time::OffsetDateTime::now_utc().date().to_string()
}

#[cfg(test)]
pub(super) fn scaffold_for_test(root: &Utf8Path, kind: &str, args: &[&str]) {
    let kind = match (kind, args) {
        ("crate", [name, deps @ ..]) => Kind::Crate {
            name: (*name).to_owned(),
            deps: deps.iter().map(|d| (*d).to_owned()).collect(),
        },
        ("module", [path]) => Kind::Module {
            path: (*path).to_owned(),
        },
        ("decision", [slug]) => Kind::Decision {
            slug: (*slug).to_owned(),
        },
        ("audit-row", [doc, area, sev, title]) => Kind::AuditRow {
            doc: (*doc).to_owned(),
            area: (*area).to_owned(),
            sev: (*sev).to_owned(),
            title: (*title).to_owned(),
        },
        _ => panic!("unknown scaffold {kind} {args:?}"),
    };
    scaffold(root, kind, "2026-12-02").unwrap();
}
