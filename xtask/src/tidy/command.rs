//! `cargo xtask tidy`: one line per error (`path:line: rule: fix`), silent
//! when clean; fails on any error.

use std::io::Write as _;

use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;

use super::check::check_filtered;
use super::merge_base::changed_files;
use super::model::{Filter, Model};
use super::rules::{ALL, write_public_api};
use super::{Finding, GitRev, Scope};
use crate::workspace;

/// Arguments of `cargo xtask tidy`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// What to print: the errors (default), errors and warnings, or JSON.
    #[arg(long, value_enum, default_value_t = Output::Errors)]
    output: Output,
    /// The revision the expectation lists and the baseline are compared against
    /// (default: the merge-base of `HEAD` with the branch's upstream
    /// integration branch, else `origin/main`, else `main`).
    #[arg(long)]
    base: Option<GitRev>,
    /// Skip the rules that need `cargo metadata` (the dependency rules).
    #[arg(long)]
    fast: bool,
    /// Read and report only this file (findings on a directory count when
    /// they contain it); repeatable. Implies `--fast`.
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<String>,
    /// Report only findings in files changed in the working tree (staged,
    /// unstaged or untracked). Implies `--fast`.
    #[arg(long)]
    changed: bool,
    /// Print what a rule enforces (`all` lists every rule) instead of checking.
    #[arg(long, value_name = "RULE")]
    explain: Option<String>,
}

/// What `tidy` prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Output {
    /// One line per error; nothing when clean.
    Errors,
    /// Errors, then one `warning:` line per warning.
    All,
    /// `{ "errors": [...], "warnings": [...] }`.
    Json,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    errors: Vec<&'a Finding>,
    warnings: Vec<&'a Finding>,
}

pub fn run(
    Args {
        output,
        base,
        fast,
        files,
        changed,
        explain,
    }: Args,
) -> anyhow::Result<()> {
    if let Some(id) = explain {
        return explain_rule(&id);
    }
    let root = workspace::root()?;
    let narrowed = changed || !files.is_empty();
    let mut files: Vec<String> = files.iter().map(|f| relative(&root, f)).collect();
    if changed {
        files.extend(changed_files(&root)?);
    }
    if !narrowed {
        let mut out = std::io::stdout().lock();
        for path in regenerate(&root)? {
            writeln!(out, "regenerated {path}: review and commit it")?;
        }
    }
    let findings = if narrowed {
        check_files(&root, base.as_ref(), &files)?
    } else if fast {
        check_filtered(&root, base.as_ref(), Scope::Fast, Filter::Everything)?
    } else {
        check_filtered(&root, base.as_ref(), Scope::Full, Filter::Everything)?
    };
    let (errors, warnings): (Vec<_>, Vec<_>) = findings.iter().partition(|f| f.is_error());
    let error_count = errors.len();

    let mut out = std::io::stdout().lock();
    if output == Output::Json {
        serde_json::to_writer_pretty(&mut out, &JsonReport { errors, warnings })?;
        writeln!(out)?;
    } else {
        for error in errors {
            writeln!(out, "{error}")?;
        }
        if output == Output::All {
            for warning in warnings {
                writeln!(out, "warning: {warning}")?;
            }
        }
    }
    anyhow::ensure!(error_count == 0, "tidy found {error_count} violation(s)");
    Ok(())
}

/// Rewrites the generated snapshots tidy owns (each crate's
/// `public-api.txt` and package moves in the mutants ledger) and returns
/// the paths written. A full `tidy` run does it before checking them,
/// and so does a scaffold. Narrowed runs
/// (`--file`, `--changed`: the editor and git hooks) never write.
pub(crate) fn regenerate(root: &Utf8Path) -> anyhow::Result<Vec<Utf8PathBuf>> {
    let model = Model::load(
        root,
        Scope::Fast,
        "HEAD".to_owned(),
        Filter::Paths(Vec::new()),
    )?;
    let mut written = write_public_api(&model)?;
    if move_survivors(&model)? {
        written.push(crate::mutants::BASELINE_PATH.into());
    }
    Ok(written)
}

/// Only regenerate an untouched ledger during the package move itself.
/// Never bless, seed or replace local edits.
fn move_survivors(model: &Model) -> anyhow::Result<bool> {
    use crate::mutants::{BASELINE_PATH, Baseline};

    let Some(text) = model.files.text(BASELINE_PATH.into())? else {
        return Ok(false);
    };
    let mut ledger = Baseline::parse(&text)?;
    if ledger.allowed.keys().all(|key| {
        model
            .packages
            .iter()
            .any(|dir| dir.starts_with("crates") && Utf8Path::new(&key.file).starts_with(dir))
    }) {
        return Ok(false);
    }
    if model
        .history
        .file_at(&model.base, BASELINE_PATH)?
        .as_deref()
        != Some(&*text)
        || !super::ratchet::rekey(
            &mut ledger.allowed,
            &model.files,
            &model.history,
            &model.base,
            |key| &mut key.file,
        )?
    {
        return Ok(false);
    }
    ledger.save(&model.root)?;
    Ok(true)
}

/// The fast rules on `files` (relative to `root`), reporting only on those
/// files: what `tidy --changed` and `--file` (the editor hook) check.
fn check_files(
    root: &Utf8Path,
    base: Option<&GitRev>,
    files: &[String],
) -> anyhow::Result<Vec<Finding>> {
    let mut findings = check_filtered(root, base, Scope::Fast, Filter::Paths(files.to_vec()))?;
    findings.retain(|f| files.iter().any(|file| concerns(f, file)));
    Ok(findings)
}

/// Whether `finding` is about `file`: the file itself or a directory holding it.
fn concerns(finding: &Finding, file: &str) -> bool {
    let path = finding.path.as_str();
    file == path || file.starts_with(&format!("{path}/"))
}

/// `file` relative to `root` when it lies below it (as given otherwise).
fn relative(root: &Utf8Path, file: &str) -> String {
    let below = Utf8Path::new(file).starts_with(root);
    let relative = below
        .then(|| file.strip_prefix(root.as_str()))
        .flatten()
        .map(|rest| rest.trim_start_matches('/'));
    relative.unwrap_or(file).to_owned()
}

/// Prints the rule `id` (or every rule for `all`): its id and what it enforces.
fn explain_rule(id: &str) -> anyhow::Result<()> {
    let rules: Vec<_> = ALL.iter().filter(|r| id == "all" || r.id() == id).collect();
    if rules.is_empty() {
        let ids: Vec<&str> = ALL.iter().map(|r| r.id()).collect();
        anyhow::bail!(
            "no tidy rule `{id}`; the rules are: {}, or `all`",
            ids.join(", ")
        );
    }
    let mut out = std::io::stdout().lock();
    for rule in rules {
        writeln!(out, "{}: {}", rule.id(), rule.description())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::concerns;
    use crate::tidy::{Finding, Rule};

    #[test]
    fn a_finding_concerns_its_file_and_files_below_its_directory() {
        let dir = Finding::error("crates/a/src", Rule::CrowdedDirectory, "x");
        assert!(concerns(&dir, "crates/a/src/x.rs"));
        assert!(!concerns(&dir, "crates/a/srcx/x.rs"));
        let file = Finding::error("crates/a/src/x.rs", Rule::FileTooLong, "x");
        assert!(concerns(&file, "crates/a/src/x.rs"));
        assert!(!concerns(&file, "crates/a/src/y.rs"));
    }
}
