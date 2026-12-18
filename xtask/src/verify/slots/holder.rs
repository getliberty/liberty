//! Taking this run's slot: where the slots live, how this run is named, and
//! what a waiting run prints; and listing who holds the slots (`runs`).

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8Path;

use super::{Slot, SlotDir, SlotPolicy, acquire};
use crate::lock::{Holder, LockFile, UNNAMED, common_dir};

/// The slot directory's name under the git common dir.
const DIR: &str = "liberty-slots";

/// Takes a verify slot for the checkout at `root`, printing who holds the
/// slots while it waits.
pub(crate) fn take(root: &Utf8Path) -> anyhow::Result<Slot> {
    let policy = SlotPolicy::load()?;
    let dir = SlotDir::new(&common_dir(root)?.join(DIR), &policy)?;
    let holder = Holder::this(root)?;
    let capacity = policy.capacity;
    acquire(&dir, &policy, &holder, |waiting| {
        let held = held_by(waiting.holders);
        let mut err = std::io::stderr().lock();
        writeln!(
            err,
            "waiting for a verify slot: {capacity}/{capacity} held by {held}"
        )
        .context("printing the verify slot holders")
    })
}

/// Who holds the slots, `; `-separated; a slot whose holder has not named
/// itself yet is named by its number.
fn held_by(holders: &[Option<Holder>]) -> String {
    let held: Vec<String> = holders
        .iter()
        .enumerate()
        .map(|(slot, holder)| match holder {
            Some(holder) => holder.to_string(),
            None => format!("slot {slot} ({UNNAMED})"),
        })
        .collect();
    held.join("; ")
}

/// The holders of every held slot, of every capacity, per-repository.
pub(crate) fn holders(root: &Utf8Path) -> anyhow::Result<Vec<Holder>> {
    let base = common_dir(root)?.join(DIR);
    let mut holders = Vec::new();
    let capacities = match base.read_dir_utf8() {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(holders),
        Err(error) => return Err(error).with_context(|| format!("listing {base}")),
    };
    for capacity in capacities {
        let capacity = capacity.with_context(|| format!("listing {base}"))?;
        // Only the `capacity-<n>` directories `SlotDir` makes.
        if !capacity.file_name().starts_with("capacity-") {
            continue;
        }
        let dir = capacity.path();
        for entry in dir
            .read_dir_utf8()
            .with_context(|| format!("listing {dir}"))?
        {
            let entry = entry.with_context(|| format!("listing {dir}"))?;
            let is_slot = entry
                .file_name()
                .strip_prefix("slot-")
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            if is_slot && let Some(holder) = LockFile::new(entry.into_path()).holder()? {
                holders.push(holder);
            }
        }
    }
    Ok(holders)
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::held_by;
    use crate::lock::Holder;

    /// A slot whose holder has not named itself yet is named by its number.
    #[test]
    fn an_unnamed_holder_is_named_by_its_slot() {
        let holder = Holder::this(Utf8Path::new("/work/a")).unwrap();
        let held = held_by(&[Some(holder), None]);
        assert!(held.contains(" in /work/a: "), "{held}");
        assert!(
            held.ends_with("; slot 1 (a run that has not named itself yet)"),
            "{held}"
        );
    }
}
