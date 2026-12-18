//! The count ratchet behind every shrink-only baseline (tidy's
//! `.config/tidy-baseline.toml`, the surviving mutants of
//! `.config/mutants-baseline.toml`): a ledger of allowed counts per key,
//! judged against the counts a run found ([`judge`]) and against the ledger
//! at a base revision ([`grown`]). One implementation; each baseline only
//! names its keys and words its messages.

use std::collections::BTreeMap;

use super::model::{Files, History};

/// Allowed (or found) counts per key.
pub(crate) type Counts<K> = BTreeMap<K, usize>;

/// A package prefix is a workspace identity only when it owns both the
/// crates glob and the dependency policy. Unknown layouts get no translation.
fn namespace(text: &str) -> anyhow::Result<Option<String>> {
    let manifest: toml::Value = toml::from_str(text)?;
    let Some(workspace) = manifest.get("workspace") else {
        return Ok(None);
    };
    let members = workspace.get("members").and_then(toml::Value::as_array);
    if !members.is_some_and(|m| m.iter().any(|v| v.as_str() == Some("crates/*"))) {
        return Ok(None);
    }
    let Some(metadata) = workspace.get("metadata").and_then(toml::Value::as_table) else {
        return Ok(None);
    };
    let mut owners = metadata
        .iter()
        .filter(|(_, table)| table.get("allowed-deps").is_some_and(toml::Value::is_table));
    Ok(match (owners.next(), owners.next()) {
        (Some((name, _)), None) if !name.is_empty() => Some(format!("{name}-")),
        _ => None,
    })
}

fn named(manifest: &str, name: &str) -> anyhow::Result<bool> {
    let manifest: toml::Value = toml::from_str(manifest)?;
    Ok(manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        == Some(name))
}

/// Require an exact bijection between the two sets of crate directories
/// and matching Cargo package names. No individual rename or partial move.
fn package_moves(
    files: &Files,
    history: &History,
    base: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let none = BTreeMap::new();
    let (Some(old), Some(new)) = (
        history.file_at(base, "Cargo.toml")?,
        files.text("Cargo.toml".into())?,
    ) else {
        return Ok(none);
    };
    let (Some(from), Some(to)) = (namespace(&old)?, namespace(&new)?) else {
        return Ok(none);
    };
    if from == to {
        return Ok(none);
    }
    let previous = history.git(&["ls-tree", "--name-only", base, "--", "crates/"])?;
    let current = files.entries("crates".into())?;
    if previous.lines().count() != current.len() {
        return Ok(none);
    }
    let mut moves = BTreeMap::new();
    for (dir, entry) in previous.lines().zip(current) {
        let Some(name) = dir.strip_prefix("crates/") else {
            return Ok(none);
        };
        let Some(suffix) = name.strip_prefix(&from) else {
            return Ok(none);
        };
        if !entry.is_dir || suffix.is_empty() || entry.name.strip_prefix(&to) != Some(suffix) {
            return Ok(none);
        }
        let dest = format!("crates/{}", entry.name);
        let Some(old) = history.file_at(base, &format!("{dir}/Cargo.toml"))? else {
            return Ok(none);
        };
        let Some(new) = files.text(camino::Utf8Path::new(&format!("{dest}/Cargo.toml")))? else {
            return Ok(none);
        };
        if !named(&old, name)? || !named(&new, &entry.name)? {
            return Ok(none);
        }
        moves.insert(name.to_owned(), entry.name);
    }
    Ok(moves)
}

/// Translate only the package component of historical keys. All other
/// components, including the relative path, rule/function and count, survive.
pub(super) fn rekey<K: Ord>(
    before: &mut Counts<K>,
    files: &Files,
    history: &History,
    base: &str,
    path: fn(&mut K) -> &mut String,
) -> anyhow::Result<bool> {
    let moves = package_moves(files, history, base)?;
    if moves.is_empty() {
        return Ok(false);
    }
    let mut changed = false;
    for (mut key, count) in std::mem::take(before) {
        let file = path(&mut key);
        if let Some((name, tail)) = file.strip_prefix("crates/").and_then(|s| s.split_once('/'))
            && let Some(dest) = moves.get(name)
        {
            *file = format!("crates/{dest}/{tail}");
            changed = true;
        }
        anyhow::ensure!(
            before.insert(key, count).is_none(),
            "package rename collides with an existing baseline entry"
        );
    }
    Ok(changed)
}

/// How a run's counts break a ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Breach<K> {
    /// More found than the ledger allows: new findings.
    Over {
        key: K,
        found: usize,
        allowed: usize,
    },
    /// Fewer found than the ledger says, on a key the run judged completely:
    /// the ledger must come down to `found` (the entry goes at 0).
    Stale {
        key: K,
        found: usize,
        allowed: usize,
    },
}

/// A ledger entry that is new or higher than at the base revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Growth<K> {
    pub(crate) key: K,
    pub(crate) was: usize,
    pub(crate) now: usize,
}

/// Every breach of `allowed` by `found`, in key order. A key found but not in
/// the ledger allows 0, so it is an `Over` with `allowed: 0`: the mutants
/// baseline reports it as a new survivor, and tidy's baseline skips its
/// summary line because the findings themselves are already listed. Stale
/// counts are reported only for keys `judged` admits (those the run covered
/// completely): a partial run may find fewer.
pub(crate) fn judge<K: Ord + Clone>(
    allowed: &Counts<K>,
    found: &Counts<K>,
    judged: impl Fn(&K) -> bool,
) -> Vec<Breach<K>> {
    let keys: std::collections::BTreeSet<&K> = allowed.keys().chain(found.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let found = found.get(key).copied().unwrap_or(0);
            let allowed = allowed.get(key).copied().unwrap_or(0);
            let key = key.clone();
            if found > allowed {
                Some(Breach::Over {
                    key,
                    found,
                    allowed,
                })
            } else if found < allowed && judged(&key) {
                Some(Breach::Stale {
                    key,
                    found,
                    allowed,
                })
            } else {
                None
            }
        })
        .collect()
}

/// The entries of `now` that are new or higher than in `before`, in key order.
pub(crate) fn grown<K: Ord + Clone>(before: &Counts<K>, now: &Counts<K>) -> Vec<Growth<K>> {
    now.iter()
        .filter_map(|(key, &now)| {
            let was = before.get(key).copied().unwrap_or(0);
            (now > was).then(|| Growth {
                key: key.clone(),
                was,
                now,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Breach, Counts, Growth, grown, judge};

    fn counts(entries: &[(&'static str, usize)]) -> Counts<&'static str> {
        entries.iter().copied().collect()
    }

    #[test]
    fn more_found_than_allowed_is_over_even_for_an_unlisted_key() {
        let allowed = counts(&[("a", 1)]);
        let found = counts(&[("a", 2), ("b", 1)]);
        let breaches = judge(&allowed, &found, |_| true);
        assert_eq!(
            breaches,
            [
                Breach::Over {
                    key: "a",
                    found: 2,
                    allowed: 1
                },
                Breach::Over {
                    key: "b",
                    found: 1,
                    allowed: 0
                },
            ]
        );
    }

    #[test]
    fn fewer_found_is_stale_only_where_the_run_judged() {
        let allowed = counts(&[("a", 3), ("b", 2)]);
        let found = counts(&[("a", 1)]);
        let breaches = judge(&allowed, &found, |key| *key == "b");
        assert_eq!(
            breaches,
            [Breach::Stale {
                key: "b",
                found: 0,
                allowed: 2
            }]
        );
        assert_eq!(judge(&allowed, &allowed, |_| true), []);
    }

    #[test]
    fn growth_is_a_new_or_higher_entry() {
        let before = counts(&[("a", 2), ("b", 1)]);
        let now = counts(&[("a", 1), ("b", 2), ("c", 1)]);
        assert_eq!(
            grown(&before, &now),
            [
                Growth {
                    key: "b",
                    was: 1,
                    now: 2
                },
                Growth {
                    key: "c",
                    was: 0,
                    now: 1
                },
            ]
        );
    }
}
