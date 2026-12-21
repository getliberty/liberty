//! Which stages and cases a `verify` run covers.

use std::collections::BTreeSet;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use crate::report::{CaseId, Stage};

/// The cases of `--cases-from <file>`: one `suite:local` id per line; blank
/// lines and lines starting with `#` are ignored.
#[derive(Clone, Debug)]
pub(super) struct CaseSet {
    pub(super) replay: bool,
    pub(super) path: Utf8PathBuf,
    pub(super) ids: BTreeSet<CaseId>,
}

impl CaseSet {
    pub(super) fn load(path: &Utf8Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let ids = Self::parse(&text).with_context(|| format!("in {path}"))?;
        Ok(Self {
            replay: false,
            path: path.to_owned(),
            ids,
        })
    }

    fn parse(text: &str) -> anyhow::Result<BTreeSet<CaseId>> {
        let mut ids = BTreeSet::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let id: CaseId = line
                .parse()
                .with_context(|| format!("line {}", number + 1))?;
            ids.insert(id);
        }
        anyhow::ensure!(!ids.is_empty(), "lists no case ids");
        Ok(ids)
    }

    /// The one suite every listed case belongs to, if there is one.
    pub(super) fn single_suite(&self) -> Option<&str> {
        let mut suites = self.ids.iter().map(|id| id.suite().as_str());
        let first = suites.next()?;
        suites.all(|s| s == first).then_some(first)
    }
}

/// Resolves the stages to run, in order:
/// - `only` (`--stage`, repeatable) runs exactly those;
/// - else `up_to` (`--up-to`) runs every stage up to it;
/// - else a `--suite` runs its own stage;
/// - else the fast loop, up to [`Stage::DEFAULT_UP_TO`].
///
/// A `--suite` whose stage is not selected is an error.
pub(super) fn select_stages(
    only: &[Stage],
    up_to: Option<Stage>,
    suite_stage: Option<Stage>,
) -> anyhow::Result<Vec<Stage>> {
    let up_to_all = |last: Stage| -> Vec<Stage> {
        Stage::all()
            .iter()
            .copied()
            .filter(|s| *s <= last)
            .collect()
    };
    let mut stages = if !only.is_empty() {
        only.to_vec()
    } else if let Some(last) = up_to {
        up_to_all(last)
    } else if let Some(stage) = suite_stage {
        vec![stage]
    } else {
        up_to_all(Stage::DEFAULT_UP_TO)
    };
    stages.sort();
    stages.dedup();
    if let Some(stage) = suite_stage {
        anyhow::ensure!(
            stages.contains(&stage),
            "the suite runs in stage `{stage}`, which this run does not select"
        );
    }
    Ok(stages)
}

#[cfg(test)]
mod tests {
    use super::{CaseSet, select_stages};
    use crate::report::Stage;

    #[test]
    fn case_set_reads_ids_and_skips_comments() {
        let ids = CaseSet::parse("# brief c-1\ngroq-suite:a\n\n  groq-suite:b  \n").unwrap();
        let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
        assert_eq!(ids, ["groq-suite:a", "groq-suite:b"]);
        let err = CaseSet::parse("groq-suite:a\nno-suite\n").unwrap_err();
        assert!(format!("{err:#}").contains("line 2"), "{err:#}");
        assert!(CaseSet::parse("# only a comment\n").is_err());
    }

    #[test]
    fn case_set_names_its_single_suite() {
        let set = |text: &str| CaseSet {
            replay: false,
            path: "x".into(),
            ids: CaseSet::parse(text).unwrap(),
        };
        assert_eq!(set("g:a\ng:b").single_suite(), Some("g"));
        assert_eq!(set("g:a\nh:b").single_suite(), None);
    }

    #[test]
    fn default_is_the_fast_loop() {
        let stages = select_stages(&[], None, None).unwrap();
        assert_eq!(
            stages,
            [
                Stage::Lint,
                Stage::Unit,
                Stage::Conformance,
                Stage::Contract
            ]
        );
    }

    #[test]
    fn explicit_stages_and_up_to() {
        let only = select_stages(&[Stage::E2e, Stage::Lint], None, None).unwrap();
        assert_eq!(only, [Stage::Lint, Stage::E2e]);
        let up_to = select_stages(&[], Some(Stage::Unit), None).unwrap();
        assert_eq!(up_to, [Stage::Lint, Stage::Unit]);
    }

    #[test]
    fn suite_selects_its_stage_or_must_be_covered() {
        let own = select_stages(&[], None, Some(Stage::E2e)).unwrap();
        assert_eq!(own, [Stage::E2e]);
        assert!(select_stages(&[], Some(Stage::Unit), Some(Stage::E2e)).is_err());
        assert!(select_stages(&[Stage::Lint], None, Some(Stage::Conformance)).is_err());
    }
}
