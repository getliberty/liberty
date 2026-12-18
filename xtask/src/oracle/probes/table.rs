//! [`all`]: every probe, in recording order.

use camino::Utf8Path;

use super::documents::{actions, mutate, releases, variants, versions};
use super::query::{graphql, groq, listen};
use super::{assets, history, management, migration};
use crate::oracle::probe::Probe;

/// Every probe, in recording order; the migration probes read their corpus
/// below the workspace `root`.
pub(crate) fn all(root: &Utf8Path) -> anyhow::Result<Vec<Probe>> {
    Ok([
        mutate::probes(),
        actions::probes(),
        versions::probes(),
        variants::probes(),
        releases::probes(),
        history::probes(),
        management::probes(),
        groq::probes(),
        graphql::probes(),
        listen::probes(),
        assets::probes(),
        migration::probes(root)?,
    ]
    .into_iter()
    .flatten()
    .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use camino::Utf8PathBuf;

    use super::all as probes_all;
    use crate::oracle::fixture;
    use crate::oracle::probe::{Action, Host, Http, Method, Phase, Probe, Scratch, UploadRoot};

    fn root() -> Utf8PathBuf {
        Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn table() -> Vec<Probe> {
        probes_all(&root()).expect("the probe table builds")
    }

    fn https(probe: &Probe) -> impl Iterator<Item = (Phase, &Http)> {
        probe.steps.iter().filter_map(|step| match &step.action {
            Action::Http(http) => Some((step.phase, http)),
            Action::Cli(_) => None,
        })
    }

    #[test]
    fn the_probe_table_is_well_formed() {
        let table = table();
        assert!(!table.is_empty(), "the probe table is empty");
        let mut names = BTreeSet::new();
        for probe in &table {
            assert!(names.insert(probe.name), "two probes named {}", probe.name);
            assert!(
                !probe.name.is_empty()
                    && probe
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "probe name {:?} is not a kebab-case file stem",
                probe.name
            );
            assert!(!probe.settles.is_empty(), "{} settles nothing", probe.name);
            assert!(
                probe.steps.iter().any(|step| step.phase == Phase::Probe),
                "{} has no probe step",
                probe.name
            );
            for step in &probe.steps {
                assert!(
                    !step.note.is_empty(),
                    "{}: a step without a note",
                    probe.name
                );
            }
            for (_, http) in https(probe) {
                // The image CDN's paths have no API version; the API's all do.
                assert_eq!(
                    http.path.starts_with("/v"),
                    http.host != Host::Cdn,
                    "{}: {} on the {:?} host",
                    probe.name,
                    http.path,
                    http.host
                );
            }
            for cli in probe.steps.iter().filter_map(|step| step.cli()) {
                assert!(
                    !cli.sanity.is_empty(),
                    "{}: a CLI step without arguments",
                    probe.name
                );
            }
            every_dataset_made_is_deleted(probe);
            // Teardown comes last: nothing probes after the cleanup.
            let phases: Vec<Phase> = probe.steps.iter().map(|step| step.phase).collect();
            let first_teardown = phases.iter().position(|p| *p == Phase::Teardown);
            if let Some(at) = first_teardown {
                assert!(
                    phases[at..].iter().all(|p| *p == Phase::Teardown),
                    "{}: a step after its teardown",
                    probe.name
                );
            }
        }
    }

    /// A dataset a probe makes is deleted by a teardown step whatever
    /// happened; the recorder deletes only the scratch dataset it made.
    fn every_dataset_made_is_deleted(probe: &Probe) {
        let deletes = |path: &str| {
            https(probe).any(|(phase, http)| {
                phase == Phase::Teardown && http.method == Method::Delete && http.path == path
            })
        };
        let scratch_dataset =
            |path: &str| probe.scratch == Scratch::Dataset && path.ends_with("/datasets/<dataset>");
        for (_, http) in https(probe) {
            let made = http.method == Method::Put
                && http
                    .path
                    .rsplit_once("/datasets/")
                    .is_some_and(|(_, name)| !name.contains('/'));
            if made && !scratch_dataset(&http.path) {
                assert!(
                    deletes(&http.path),
                    "{}: makes {} but has no teardown step that deletes it",
                    probe.name,
                    http.path
                );
            }
        }
        // A probe without a scratch dataset that names `<dataset>` made it.
        let names_dataset = https(probe).any(|(_, http)| http.path.contains("<dataset>"))
            || probe.steps.iter().any(|step| {
                step.cli()
                    .is_some_and(|cli| cli.sanity.iter().any(|arg| arg.contains("<dataset>")))
            });
        if probe.scratch == Scratch::None && names_dataset {
            assert!(
                https(probe).any(|(phase, http)| phase == Phase::Teardown
                    && http.method == Method::Delete
                    && http.path.ends_with("/datasets/<dataset>")),
                "{}: makes <dataset> but has no teardown step that deletes it",
                probe.name
            );
        }
    }

    /// Every upload names a file that exists below its root.
    #[test]
    fn every_upload_input_exists() {
        let root = root();
        let inputs = root.join(fixture::DIR).join(fixture::INPUTS);
        for probe in table() {
            for (_, http) in https(&probe) {
                let Some(upload) = &http.upload else { continue };
                let base = match upload.root {
                    UploadRoot::Inputs => &inputs,
                    UploadRoot::Workspace => &root,
                };
                assert!(
                    base.join(&upload.file).is_file(),
                    "{}: no input file {}",
                    probe.name,
                    upload.file
                );
            }
        }
    }
}
