//! The release lifecycle as one trace (every transition, each disallowed one
//! next to it: OQ-27, OQ-29), the release actions below their API version,
//! and the release limit (OQ-18).

use serde_json::json;

use super::super::steps::{ACTIONS_VERSION, actions, doc};
use crate::oracle::probe::{Http, Probe, Scratch};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![release_lifecycle(), release_limit()]
}

const RELEASE: &str = "sanity.action.release";

/// The release action `kind` on `rOracle`.
fn release(kind: &str) -> Http {
    actions(
        ACTIONS_VERSION,
        json!([{"actionType": format!("{RELEASE}.{kind}"), "releaseId": "rOracle"}]),
    )
}

fn read() -> Http {
    doc(ACTIONS_VERSION, "_.releases.rOracle")
}

fn release_lifecycle() -> Probe {
    let v = ACTIONS_VERSION;
    let create = json!([{"actionType": format!("{RELEASE}.create"), "releaseId": "rOracle", "metadata": {"title": "Oracle", "releaseType": "undecided"}}]);
    let edit = |title: &str| json!([{"actionType": format!("{RELEASE}.edit"), "releaseId": "rOracle", "patch": {"set": {"metadata": {"title": title, "releaseType": "undecided"}}}}]);
    Probe {
        name: "release-lifecycle",
        settles: "the release lifecycle trace; OQ-27 (edit while scheduled), OQ-29 (disallowed transitions, create of an existing id)",
        scratch: Scratch::Dataset,
        steps: vec![
            actions("v2021-03-25", create.clone()).note("create below the release API version"),
            actions(v, create.clone()).note("create"),
            read().note("the new release"),
            actions(v, create).note("create of an existing id"),
            actions(v, edit("Edited")).note("edit while active"),
            release("unschedule").note("unschedule while active"),
            release("unarchive").note("unarchive while active"),
            actions(v, json!([{"actionType": format!("{RELEASE}.schedule"), "releaseId": "rOracle", "publishAt": "2099-01-01T00:00:00.000Z"}]))
                .note("schedule"),
            read().note("the scheduled release"),
            actions(v, edit("Edited while scheduled")).note("edit while scheduled"),
            release("delete").note("delete while scheduled"),
            release("archive").note("archive while scheduled"),
            release("unschedule").note("unschedule"),
            release("archive").note("archive"),
            read().note("the archived release"),
            actions(v, edit("Edited while archived")).note("edit while archived"),
            release("publish").note("publish while archived"),
            release("unarchive").note("unarchive"),
            read().note("the unarchived release"),
            release("publish").note("publish of an empty release"),
            read().note("the published release"),
            release("archive").note("archive while published"),
            release("delete").note("delete while published"),
            read().note("after delete"),
            release("delete").note("delete of a missing release"),
            release("publish").note("publish of a missing release"),
        ],
    }
}

fn release_limit() -> Probe {
    let steps = (1..=12)
        .map(|n| {
            actions(ACTIONS_VERSION, json!([{"actionType": format!("{RELEASE}.create"), "releaseId": format!("rLimit{n}"), "metadata": {"releaseType": "asap"}}]))
                .note(format!("active release number {n}"))
        })
        .collect();
    Probe {
        name: "release-limit",
        settles: "OQ-18 (status and body of releaseLimitExceededError)",
        scratch: Scratch::Dataset,
        steps,
    }
}
