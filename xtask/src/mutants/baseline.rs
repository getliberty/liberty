//! The surviving-mutant baseline, `.config/mutants-baseline.toml`: how many
//! mutants of each function survived when its target was seeded. Judged
//! with tidy's count ratchet (`crate::tidy::ratchet`): a new survivor fails
//! the run; fewer survivors lower the entry (`--bless`); a target is seeded
//! once (`seeded`), by an owner-reviewed `--bless` run. Tidy rejects any
//! entry that grew versus the base revision (rule `mutants-baseline`).

use std::collections::BTreeSet;
use std::fmt;

use anyhow::Context as _;
use camino::Utf8Path;
use serde::{Deserialize, Serialize};

use super::outcomes::{Mutant, Verdict};
use super::targets::TargetId;
use crate::tidy::ratchet::{self, Breach, Counts};

/// The baseline file, relative to the workspace root.
pub(crate) const PATH: &str = ".config/mutants-baseline.toml";

const HEADER: &str = "\
# Surviving mutants per function (cargo xtask mutants; decision:
# docs/decisions/2026-12-05-mutation-testing-with-cargo-mutants.md). Generated:
# never edit by hand. Counts may only go down: kill a survivor with a test,
# then `cargo xtask mutants --module <target> --bless` lowers its entry.
# `seeded` lists the targets whose survivors are recorded; seeding one is an
# owner-reviewed act. `cargo xtask tidy` (rule mutants-baseline) rejects any
# entry that grew versus the merge-base.
";

/// Where survivors are counted: one function of one file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Key {
    pub(crate) file: String,
    /// `None` for a mutant outside any function (a `const` initialiser).
    pub(crate) function: Option<String>,
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.function {
            Some(function) => write!(f, "{} `{function}`", self.file),
            None => write!(f, "{} (outside any function)", self.file),
        }
    }
}

/// The baseline: the seeded targets and the allowed survivors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Baseline {
    pub(crate) seeded: BTreeSet<TargetId>,
    pub(crate) allowed: Counts<Key>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    seeded: Vec<TargetId>,
    #[serde(default)]
    survivor: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    function: Option<String>,
    count: usize,
}

impl Baseline {
    /// Parses the text of [`PATH`].
    pub(crate) fn parse(text: &str) -> anyhow::Result<Self> {
        let file: File = toml::from_str(text).with_context(|| format!("parsing {PATH}"))?;
        Ok(Self {
            seeded: file.seeded.into_iter().collect(),
            allowed: file
                .survivor
                .into_iter()
                .map(|entry| {
                    let key = Key {
                        file: entry.file,
                        function: entry.function,
                    };
                    (key, entry.count)
                })
                .collect(),
        })
    }

    /// The baseline of the checkout at `root`; empty when the file is missing.
    pub(crate) fn load(root: &Utf8Path) -> anyhow::Result<Self> {
        let path = root.join(PATH);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {path}")),
        }
    }

    /// The text of [`PATH`]: the header, then the entries in key order.
    pub(crate) fn render(&self) -> anyhow::Result<String> {
        let file = File {
            seeded: self.seeded.iter().copied().collect(),
            survivor: self
                .allowed
                .iter()
                .filter(|(_, count)| **count > 0)
                .map(|(key, &count)| Entry {
                    file: key.file.clone(),
                    function: key.function.clone(),
                    count,
                })
                .collect(),
        };
        let body = toml::to_string(&file).context("rendering the mutants baseline")?;
        Ok(format!("{HEADER}\n{body}"))
    }

    /// Writes [`Self::render`] to [`PATH`] under `root`.
    pub(crate) fn save(&self, root: &Utf8Path) -> anyhow::Result<()> {
        crate::fs::replace_file(&root.join(PATH), self.render()?.as_bytes())
    }
}

/// A run's verdicts counted per [`Key`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Mutants every test let through: more than allowed is a new survivor.
    pub(crate) survived: Counts<Key>,
    /// Survivors plus timeouts: how far an entry may come down. A timeout
    /// says only that the tests ran past the bound (on a busy machine a
    /// survivor can time out), so it never lowers an entry, and a seeding
    /// records it.
    pub(crate) floor: Counts<Key>,
}

/// Counts `mutants` per function.
pub(crate) fn tally(mutants: &[Mutant]) -> Tally {
    let mut tally = Tally::default();
    for mutant in mutants {
        let key = || Key {
            file: mutant.file.clone(),
            function: mutant.function.clone(),
        };
        match mutant.verdict {
            Verdict::Survived => {
                *tally.survived.entry(key()).or_default() += 1;
                *tally.floor.entry(key()).or_default() += 1;
            }
            Verdict::Timeout => *tally.floor.entry(key()).or_default() += 1,
            Verdict::Caught | Verdict::Unviable => {}
        }
    }
    tally
}

/// How a run's survivors compare with the baseline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Judgement {
    /// Functions with more survivors than the baseline allows: the run fails.
    pub(crate) new: Vec<Breach<Key>>,
    /// Functions whose survivors and timeouts are fewer than the entry: it
    /// must come down (`--bless`).
    pub(crate) lowered: Vec<Breach<Key>>,
}

/// Judges `tally` against `baseline`: new survivors by [`Tally::survived`],
/// stale entries by [`Tally::floor`] and only for keys `complete` admits
/// (files every mutant of which the run tested).
pub(crate) fn judge(
    baseline: &Baseline,
    tally: &Tally,
    complete: impl Fn(&Key) -> bool,
) -> Judgement {
    let over = ratchet::judge(&baseline.allowed, &tally.survived, |_| false);
    let stale = ratchet::judge(&baseline.allowed, &tally.floor, complete);
    Judgement {
        new: over
            .into_iter()
            .filter(|b| matches!(b, Breach::Over { .. }))
            .collect(),
        lowered: stale
            .into_iter()
            .filter(|b| matches!(b, Breach::Stale { .. }))
            .collect(),
    }
}

impl Baseline {
    /// The baseline after a complete run of `targets` found `tally`: their
    /// entries lowered to [`Tally::floor`], and the unseeded ones among them
    /// seeded with it. Never raises an entry of a seeded target.
    pub(crate) fn blessed(
        &self,
        targets: &[TargetId],
        tally: &Tally,
        owns: impl Fn(TargetId, &Key) -> bool,
    ) -> Self {
        let found = &tally.floor;
        let mut next = self.clone();
        for &target in targets {
            let seeding = !self.seeded.contains(&target);
            for (key, count) in &mut next.allowed {
                if owns(target, key) {
                    let found = found.get(key).copied().unwrap_or(0);
                    *count = if seeding { found } else { found.min(*count) };
                }
            }
            if seeding {
                for (key, &count) in found.iter().filter(|(key, _)| owns(target, key)) {
                    next.allowed.insert(key.clone(), count);
                }
                next.seeded.insert(target);
            }
        }
        next.allowed.retain(|_, count| *count > 0);
        next
    }
}
