//! Runs every rule of the registry over one model of the workspace, then
//! applies the baseline.

use anyhow::Context as _;
use camino::Utf8Path;

use super::model::{Filter, Model};
use super::rules::{ALL, Reach, Requires, TidyRule};
use super::{Finding, GitRev, apply_baseline, integrity_base};

/// Which rules run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every rule.
    Full,
    /// Every rule except those that need `cargo metadata` (the dependency and
    /// clippy-config rules) and the suite checkouts: for git hooks and editor
    /// hooks.
    Fast,
}

/// All findings for the workspace at `root`, sorted; warnings included. The
/// monotonic rules compare against `base`, by default [`integrity_base`].
pub fn check(root: &Utf8Path, base: Option<&GitRev>) -> anyhow::Result<Vec<Finding>> {
    check_scoped(root, base, Scope::Full)
}

/// [`check`] restricted to `scope`.
pub fn check_scoped(
    root: &Utf8Path,
    base: Option<&GitRev>,
    scope: Scope,
) -> anyhow::Result<Vec<Finding>> {
    check_filtered(root, base, scope, Filter::Everything)
}

/// Every rule ([`Scope::Full`]) over the changed `files` (relative to
/// `root`): what `verify --affected` checks. Rules that read only files
/// report on those files; workspace-wide rules ([`Reach::Workspace`]) report
/// everywhere, so a change that breaks something elsewhere still fails.
pub fn check_changed(
    root: &Utf8Path,
    base: Option<&GitRev>,
    files: &[String],
) -> anyhow::Result<Vec<Finding>> {
    check_filtered(root, base, Scope::Full, Filter::Paths(files.to_vec()))
}

/// [`check_scoped`] over the files `filter` admits only.
pub(super) fn check_filtered(
    root: &Utf8Path,
    base: Option<&GitRev>,
    scope: Scope,
    filter: Filter,
) -> anyhow::Result<Vec<Finding>> {
    let (base, fallback) = if let Some(rev) = base {
        (rev.to_string(), None)
    } else {
        let base = integrity_base(root)?;
        (base.rev.to_string(), base.fallback)
    };
    let model = Model::load(root, scope, base.clone(), filter)?;
    let filter = &model.filter;
    let mut findings: Vec<Finding> = fallback.into_iter().collect();
    for rule in ALL {
        if rule.requires() == Requires::CargoMetadata && scope == Scope::Fast {
            continue;
        }
        let found = rule
            .check(&model)
            .with_context(|| format!("tidy rule `{}`", rule.id()))?;
        findings.extend(kept(*rule, filter, found));
    }
    // Stale baseline counts are judged for the rules that ran here completely,
    // on the files this run read; lint entries (`clippy::<lint>`) are judged
    // by the lint stage.
    let judged = |rule: &str, path: &str| {
        scope == Scope::Full && !Finding::is_lint_rule(rule) && filter.admits(Utf8Path::new(path))
    };
    let mut findings = apply_baseline(root, Some(&base), findings, &judged)?;
    findings.sort();
    Ok(findings)
}

/// The findings of `rule` a run over `filter` reports: a rule that reads
/// only the admitted files reports on them; a workspace-wide rule anywhere.
fn kept(rule: &dyn TidyRule, filter: &Filter, mut found: Vec<Finding>) -> Vec<Finding> {
    if rule.reach() == Reach::Files {
        found.retain(|f| filter.touches(&f.path));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::kept;
    use crate::tidy::model::Filter;
    use crate::tidy::rules::{ALL, TidyRule};
    use crate::tidy::{Finding, Rule};

    fn rule(id: &str) -> &'static dyn TidyRule {
        *ALL.iter().find(|r| r.id() == id).unwrap()
    }

    #[test]
    fn a_run_over_changed_files_keeps_workspace_findings_anywhere_and_file_findings_on_those_files()
    {
        let changed = Filter::Paths(vec!["crates/a/src/lib.rs".into()]);
        let at = |path: &str| Finding::error(path, Rule::RootLayout, "x");
        // A workspace-wide rule: a finding the change causes elsewhere stays.
        for id in [
            "root-layout",
            "dependencies",
            "clippy-config",
            "expectations",
            "module-tree",
        ] {
            assert_eq!(
                kept(rule(id), &changed, vec![at("elsewhere/x.toml")]).len(),
                1,
                "{id}"
            );
        }
        // A per-file rule: only findings on the changed file (or its dirs).
        let sized = kept(
            rule("file-size"),
            &changed,
            vec![
                at("crates/a/src/lib.rs"),
                at("crates/a/src"),
                at("crates/b/src/lib.rs"),
            ],
        );
        let paths: Vec<&str> = sized.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["crates/a/src/lib.rs", "crates/a/src"]);
    }
}
