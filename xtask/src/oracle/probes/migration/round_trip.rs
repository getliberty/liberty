//! The migration probe, `migration-round-trip`: the corpus seeded once into
//! the scratch dataset, then by the pinned CLI an export (kept as
//! `migration/export`), a raw export of the same dataset (kept as
//! `migration/raw-export`), the import of exactly that first export into a
//! second dataset, and that dataset's export (kept as
//! `migration/round-trip`). The three archives share one source, so an
//! import's output compares with its input. When the export or the import
//! fails, that is the finding: the steps that need its output are recorded
//! as not run. They are kept under
//! `conformance/fixtures/oracle/` with their revisions and timestamps; only
//! secrets are replaced. `settles` names the questions it answers by id
//! (`MIG-<n>`).

use camino::Utf8Path;
use serde_json::json;

use super::corpus::Corpus;
use super::seed;
use crate::oracle::probe::{Cli, Gate, Host, Http, Probe, Scratch, Step};
use crate::oracle::probes::steps::ACTIONS_VERSION;

/// The second dataset: the import's target.
const IMPORTED: &str = "<dataset>-import";

/// The export the import reads: the first kept archive.
const EXPORT: &str = "export.tar.gz";

/// The migration probe, seeding its scratch dataset from the corpus below
/// `root`.
pub(in crate::oracle::probes) fn probes(root: &Utf8Path) -> anyhow::Result<Vec<Probe>> {
    Ok(vec![round_trip(seed::steps(&Corpus::load(root)?)?)])
}

/// `sanity dataset <args…> --project <projectId>`: the run directory has no
/// `sanity.cli.ts`, and the pinned CLI (8.37, `CI=true`) takes the project
/// from this flag before any config.
fn dataset(args: &[&str]) -> Cli {
    Cli::sanity(&[&["dataset"], args, &["--project", "<projectId>"]].concat())
}

/// Every transaction on `dataset`, without content: how the writes are
/// shaped (one per mutation, the import's batches and patch passes).
fn transactions(dataset: &str) -> Http {
    Http::get(
        Host::Project,
        &format!("/{ACTIONS_VERSION}/data/history/{dataset}/transactions"),
    )
    .query("excludeContent", "true")
}

fn round_trip(seed: Vec<Step>) -> Probe {
    let imported = format!("/v1/datasets/{IMPORTED}");
    let steps = [
        transactions("<dataset>").note("the seeding's transactions"),
        dataset(&["export", "<dataset>", EXPORT])
            .keeps(EXPORT, "migration/export")
            .note("export the seeded dataset, assets included: the import's input")
            .gates(Gate::Export),
        dataset(&["export", "<dataset>", "raw.tar.gz", "--raw"])
            .keeps("raw.tar.gz", "migration/raw-export")
            .note("raw export of the same dataset"),
        Http::put(Host::Project, &imported, json!({"aclMode": "private"}))
            .note("setup: the import's target dataset")
            .setup()
            .needs(Gate::Export)
            .gates(Gate::Target),
        dataset(&["import", EXPORT, "--dataset", IMPORTED, "--replace"])
            .note("import the kept export into the second dataset")
            .needs(Gate::Target)
            .gates(Gate::Import),
        transactions(IMPORTED)
            .note("the import's transactions")
            .needs(Gate::Import),
        dataset(&["export", IMPORTED, "round-trip.tar.gz"])
            .keeps("round-trip.tar.gz", "migration/round-trip")
            .note("export the imported dataset")
            .needs(Gate::Import),
        Http::delete(Host::Project, &imported)
            .note("delete the import's target dataset")
            .teardown()
            .needs(Gate::Target),
    ];
    Probe {
        name: "migration-round-trip",
        settles: "MIG-1 MIG-2 MIG-3 MIG-4 MIG-5 MIG-6 MIG-7 MIG-8: what a hosted export of the \
                  seeded migration corpus holds, raw and not, and what `sanity dataset import \
                  --replace` of exactly that export writes (timestamps, revisions and \
                  transactions, asset ids, metadata and fields, key order, `_.` documents, asset \
                  hashes)",
        scratch: Scratch::Dataset,
        steps: seed.into_iter().chain(steps).collect(),
    }
}
