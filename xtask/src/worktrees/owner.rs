//! Who holds a worktree lock: the pid (and start time) a lock reason names,
//! checked against the live processes. Claude Code locks an agent worktree
//! with its session's `(pid N start <lstart>)`; while that process lives,
//! the worktree may be in use by a subagent even when nothing runs in it, so
//! `--unlock-merged` unlocks only a lock whose owner is provably gone.

use anyhow::Context as _;
use time::PrimitiveDateTime;
use time::format_description::BorrowedFormatItem;

use crate::process::ProcessTable;

/// The owner of a lock, as far as its reason tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LockOwner {
    /// The named process runs and nothing shows it is another process than
    /// the one that took the lock: the worktree may be in use.
    Live { pid: u32 },
    /// The named process is gone, or its pid belongs to a process that
    /// provably started after the recorded start.
    Gone { pid: u32 },
    /// The pid runs, but the recorded or the live start time cannot be
    /// read: nothing tells whether it is the same process.
    Unchecked { pid: u32 },
    /// The reason names no pid: nothing tells whether its owner lives.
    Unnamed,
}

/// The pid and start time (`ps -o lstart` text, whitespace collapsed) a
/// lock `reason` names: `… (pid 67791 start Thu Dec  3 08:30:05 2026)`.
pub(super) fn named(reason: &str) -> Option<(u32, Option<String>)> {
    let (_, after) = reason.split_once("pid ")?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    let pid = digits.parse().ok()?;
    let start = after[digits.len()..]
        .trim_start()
        .strip_prefix("start ")
        .map(|rest| match rest.split_once(')') {
            Some((start, _)) => normalise(start),
            None => normalise(rest),
        });
    Some((pid, start))
}

/// `text` with runs of whitespace collapsed (`ps` pads the day).
fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The owner of the lock with `reason`, checked now.
pub(super) fn owner(reason: &str) -> anyhow::Result<LockOwner> {
    let Some((pid, start)) = named(reason) else {
        return Ok(LockOwner::Unnamed);
    };
    let Some(running) = ProcessTable::probe(pid)? else {
        return Ok(LockOwner::Gone { pid });
    };
    Ok(match start {
        // No start time recorded: a live pid counts as the owner.
        None => LockOwner::Live { pid },
        Some(recorded) => same_process(pid, &recorded, running.started)?,
    })
}

/// The `lstart` text: `Thu Dec 3 08:30:05 2026` (whitespace collapsed).
const LSTART: &str =
    "[weekday repr:short] [month repr:short] [day padding:none] [hour]:[minute]:[second] [year]";

/// The furthest a local clock runs behind UTC (UTC−12): the recorded text,
/// in whatever zone it was written, names an instant no later than its
/// value read as UTC plus this.
const MAX_BEHIND_UTC: i64 = 12 * 3600;

/// Whether the live process `pid` (started at `live`, Unix seconds) is the
/// one that recorded `recorded`: `Gone` only when both times are read and
/// the live process provably started later; `Unchecked` when either is
/// unreadable.
fn same_process(pid: u32, recorded: &str, live: Option<u64>) -> anyhow::Result<LockOwner> {
    let (Some(recorded), Some(live)) = (parse_lstart(recorded)?, live) else {
        return Ok(LockOwner::Unchecked { pid });
    };
    let latest = recorded.assume_utc().unix_timestamp() + MAX_BEHIND_UTC;
    // Compared as i128: both an i64 and a u64 fit without loss.
    Ok(if i128::from(live) > i128::from(latest) {
        LockOwner::Gone { pid }
    } else {
        LockOwner::Live { pid }
    })
}

/// The parsed [`LSTART`] format.
fn lstart_format() -> anyhow::Result<Vec<BorrowedFormatItem<'static>>> {
    time::format_description::parse_borrowed::<2>(LSTART)
        .with_context(|| format!("the `lstart` format {LSTART:?} is invalid; fix `LSTART`"))
}

/// `text` (an `lstart` time) read without a zone, or `None` when it is no
/// such time (another format, another language).
fn parse_lstart(text: &str) -> anyhow::Result<Option<PrimitiveDateTime>> {
    let format = lstart_format()?;
    // A text that does not parse is an outcome (`Unchecked`), not a failure.
    Ok(PrimitiveDateTime::parse(&normalise(text), &format).ok())
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::{LockOwner, MAX_BEHIND_UTC, lstart_format, named, owner, same_process};
    use crate::process::ProcessTable;

    /// `unix` rendered as `ps -o lstart` prints it in UTC.
    fn lstart(unix: u64) -> String {
        let format = lstart_format().unwrap();
        OffsetDateTime::from_unix_timestamp(i64::try_from(unix).unwrap())
            .unwrap()
            .format(&format)
            .unwrap()
    }

    #[test]
    fn the_claude_lock_reason_names_its_pid_and_start() {
        assert_eq!(
            named("claude agent agent-a1 (pid 67791 start Thu Dec  3 08:30:05 2026)"),
            Some((67791, Some("Thu Dec 3 08:30:05 2026".to_owned())))
        );
        assert_eq!(named("claude agent (pid 1)"), Some((1, None)));
        assert_eq!(named("kept by hand"), None);
    }

    #[test]
    fn a_live_pid_with_its_own_start_time_is_live() {
        let me = std::process::id();
        let start = ProcessTable::one(me).find(me).unwrap().started.unwrap();
        assert_eq!(
            owner(&format!("x (pid {me} start {})", lstart(start))).unwrap(),
            LockOwner::Live { pid: me }
        );
        assert_eq!(
            owner(&format!("x (pid {me})")).unwrap(),
            LockOwner::Live { pid: me }
        );
    }

    #[test]
    fn a_start_in_any_zone_up_to_utc_minus_12_is_the_same_process() {
        let recorded = "Thu Dec  3 08:30:05 2026";
        let utc = 1_796_286_605; // 2026-12-03 08:30:05 UTC
        assert_eq!(lstart(utc), "Thu Dec 3 08:30:05 2026");
        for live in [utc, utc + 3600, utc - 14 * 3600, utc + 12 * 3600] {
            assert_eq!(
                same_process(7, recorded, Some(live)).unwrap(),
                LockOwner::Live { pid: 7 }
            );
        }
        let later = u64::try_from(1_796_286_605 + MAX_BEHIND_UTC + 1).unwrap();
        assert_eq!(
            same_process(7, recorded, Some(later)).unwrap(),
            LockOwner::Gone { pid: 7 }
        );
    }

    #[test]
    fn an_unreadable_time_leaves_the_owner_unchecked() {
        let live = Some(1_796_286_605);
        for recorded in [
            "yesterday",
            "2026-12-03T08:30:05Z",
            "jeu. déc. 3 08:30:05 2026",
            "",
        ] {
            assert_eq!(
                same_process(7, recorded, live).unwrap(),
                LockOwner::Unchecked { pid: 7 },
                "{recorded:?}"
            );
        }
        assert_eq!(
            same_process(7, "Thu Dec 3 08:30:05 2026", None).unwrap(),
            LockOwner::Unchecked { pid: 7 }
        );
    }

    #[test]
    fn a_dead_pid_or_one_reused_later_is_gone() {
        let me = std::process::id();
        assert_eq!(
            owner(&format!("x (pid {me} start Mon Jan  1 00:00:00 2001)")).unwrap(),
            LockOwner::Gone { pid: me }
        );
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(
            owner(&format!("x (pid {pid})")).unwrap(),
            LockOwner::Gone { pid }
        );
        assert_eq!(owner("kept by hand").unwrap(), LockOwner::Unnamed);
    }
}
