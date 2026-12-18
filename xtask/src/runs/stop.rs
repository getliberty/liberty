//! Which process group `runs stop` may signal: only the run that holds this
//! checkout's run lock. Any other target is refused, naming its checkout.

use camino::Utf8Path;

use crate::lock::Holder;

/// The process group to interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) group: u32,
}

/// Picks the group to stop. `own` is this checkout's run (the run lock's
/// holder), `pid` the run the caller named, `others` the slot holders of
/// every checkout, `caller_group` the caller's own process group (never
/// signalled: that would stop the caller).
pub(super) fn target(
    checkout: &Utf8Path,
    own: Option<&Holder>,
    pid: Option<u32>,
    others: &[Holder],
    caller_group: u32,
) -> anyhow::Result<Target> {
    let Some(own) = own else {
        if let Some(pid) = pid {
            return Err(not_ours(checkout, pid, others));
        }
        anyhow::bail!(
            "no verify or ready runs in {checkout}; `cargo xtask runs` lists the runs of every checkout"
        )
    };
    if let Some(pid) = pid.filter(|pid| *pid != own.pid) {
        return Err(not_ours(checkout, pid, others));
    }
    anyhow::ensure!(
        own.group != caller_group,
        "the run ({own}) is in this command's own process group, so stopping it would stop this \
         command too; interrupt it where it runs (Ctrl-C)"
    );
    // One script may start runs in several checkouts in one group: then
    // the signal would stop theirs too.
    if let Some(shared) = others
        .iter()
        .find(|holder| holder.group == own.group && holder.checkout != checkout)
    {
        anyhow::bail!(
            "the run ({own}) shares process group {} with a run of {} ({shared}); stopping the group \
             would stop that run too, so interrupt this one where it runs (Ctrl-C or `kill -INT {}`)",
            own.group,
            shared.checkout,
            own.pid
        );
    }
    Ok(Target { group: own.group })
}

fn not_ours(checkout: &Utf8Path, pid: u32, others: &[Holder]) -> anyhow::Error {
    match others.iter().find(|holder| holder.pid == pid) {
        Some(holder) => anyhow::anyhow!(
            "pid {pid} is a run of {}, not of {checkout}; only that checkout's owner stops it \
             (`cargo xtask runs stop` there)",
            holder.checkout
        ),
        None => anyhow::anyhow!(
            "pid {pid} is no verify run of {checkout}; `cargo xtask runs` lists the runs"
        ),
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{Target, target};
    use crate::lock::Holder;

    fn holder(checkout: &str, pid: u32, group: u32) -> Holder {
        let mut holder = Holder::this(Utf8Path::new(checkout)).unwrap();
        holder.pid = pid;
        holder.group = group;
        holder
    }

    #[test]
    fn stop_targets_this_checkouts_run_group() {
        let own = holder("/a", 10, 9);
        let found = target(Utf8Path::new("/a"), Some(&own), None, &[], 1).unwrap();
        assert_eq!(found, Target { group: 9 });
        let named = target(Utf8Path::new("/a"), Some(&own), Some(10), &[], 1).unwrap();
        assert_eq!(named, Target { group: 9 });
    }

    #[test]
    fn another_checkouts_run_is_refused_naming_its_checkout() {
        let own = holder("/a", 10, 9);
        let other = holder("/b", 20, 19);
        for own in [None, Some(&own)] {
            let error = target(
                Utf8Path::new("/a"),
                own,
                Some(20),
                std::slice::from_ref(&other),
                1,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("a run of /b"), "{error}");
        }
    }

    #[test]
    fn a_group_shared_with_another_checkouts_run_is_refused() {
        let own = holder("/a", 10, 9);
        let same_checkout = holder("/a", 11, 9);
        let found = target(
            Utf8Path::new("/a"),
            Some(&own),
            None,
            std::slice::from_ref(&same_checkout),
            1,
        )
        .unwrap();
        assert_eq!(found, Target { group: 9 });
        let other = holder("/b", 20, 9);
        let error = target(
            Utf8Path::new("/a"),
            Some(&own),
            None,
            std::slice::from_ref(&other),
            1,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("a run of /b"), "{error}");
    }

    #[test]
    fn nothing_to_stop_and_the_callers_own_group_are_refused() {
        let error = target(Utf8Path::new("/a"), None, None, &[], 1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no verify or ready runs in /a"), "{error}");
        let own = holder("/a", 10, 1);
        let error = target(Utf8Path::new("/a"), Some(&own), None, &[], 1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("own process group"), "{error}");
    }
}
