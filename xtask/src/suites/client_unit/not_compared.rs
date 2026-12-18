//! The requests whose canned answer the verdict did not compare, counted by
//! reason and listed: a line on stderr and `not-compared.txt` in the
//! suite's artifacts, so a loosened comparison can never hide.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;

use anyhow::Context as _;

use super::record::SUITE_ID;
use super::replay::NotComparable;
use super::vitest::artifacts;
use crate::report::CaseId;

/// Writes the list of the `selected` requests among `not_compared` and
/// prints the counts.
pub(super) fn report(
    not_compared: &[(CaseId, NotComparable)],
    selected: &BTreeSet<CaseId>,
) -> anyhow::Result<()> {
    let listed: Vec<&(CaseId, NotComparable)> = not_compared
        .iter()
        .filter(|(id, _)| selected.contains(id))
        .collect();
    let mut counts: BTreeMap<NotComparable, usize> = BTreeMap::new();
    let mut text = String::new();
    for (id, why) in &listed {
        *counts.entry(*why).or_default() += 1;
        writeln!(text, "{why:?}\t{id}").context("listing a request not compared")?;
    }
    let path = artifacts(SUITE_ID)?.join("not-compared.txt");
    std::fs::write(&path, text).with_context(|| format!("writing {path}"))?;
    let summary: Vec<String> = counts
        .iter()
        .map(|(why, count)| format!("{why:?} {count}"))
        .collect();
    writeln!(
        std::io::stderr(),
        "{SUITE_ID}: {} canned answer(s) not compared ({}); listed in {path}",
        listed.len(),
        if summary.is_empty() {
            "none".to_owned()
        } else {
            summary.join(", ")
        }
    )
    .context("writing to stderr")
}
