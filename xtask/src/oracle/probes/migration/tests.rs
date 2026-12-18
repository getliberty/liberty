//! Offline checks of the migration corpus and probes: the corpus is well
//! formed, its binary assets are what the generator writes, and the probes
//! name their questions; the helpers `shapes` shares.

use std::collections::BTreeSet;

use camino::Utf8PathBuf;
use serde_json::{Map, Value};

use super::corpus::{self, AssetKind, Corpus, DIR, Role};
use super::round_trip::probes;
use crate::oracle::corpus_assets::FILES;
use crate::oracle::probe::Gate;

pub(super) fn root() -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub(super) fn corpus() -> Corpus {
    Corpus::load(&root()).expect("the corpus loads")
}

pub(super) fn read(file: &str) -> Vec<u8> {
    let path = root().join(DIR).join(file);
    std::fs::read(&path).unwrap_or_else(|error| panic!("reading {path}: {error}"))
}

pub(super) fn ids(corpus: &Corpus) -> Vec<&str> {
    corpus
        .documents
        .iter()
        .map(|document| corpus::id(&document.fields).expect("an id"))
        .collect()
}

pub(super) fn roles(corpus: &Corpus) -> Vec<(&str, Role)> {
    ids(corpus)
        .into_iter()
        .map(|id| (id, corpus::role(id).expect("a valid id")))
        .collect()
}

pub(super) fn document<'c>(corpus: &'c Corpus, id: &str) -> &'c Map<String, Value> {
    corpus
        .documents
        .iter()
        .map(|document| &document.fields)
        .find(|fields| corpus::id(fields).ok() == Some(id))
        .unwrap_or_else(|| panic!("no corpus document {id}"))
}

/// Every value below `value`, `value` included, depth first.
pub(super) fn walk(value: &Value) -> Vec<&Value> {
    let mut out = vec![value];
    match value {
        Value::Array(items) => items.iter().for_each(|item| out.extend(walk(item))),
        Value::Object(fields) => fields.values().for_each(|item| out.extend(walk(item))),
        _ => {}
    }
    out
}

pub(super) fn all_values(corpus: &Corpus) -> Vec<&Value> {
    corpus
        .documents
        .iter()
        .flat_map(|document| document.fields.values().flat_map(walk))
        .collect()
}

pub(super) fn depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Object(fields) => 1 + fields.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// The corpus files each document's pointers name, per document id.
pub(super) fn pointed(corpus: &Corpus) -> Vec<(&str, String)> {
    corpus
        .documents
        .iter()
        .flat_map(|document| {
            let id = corpus::id(&document.fields).expect("an id");
            corpus::pointers(&Value::Object(document.fields.clone()))
                .expect("valid pointers")
                .into_iter()
                .map(move |(_, file)| (id, file))
        })
        .collect()
}

#[test]
fn migration_corpus_is_well_formed() {
    let corpus = corpus();
    assert!(!corpus.documents.is_empty(), "the corpus has no documents");
    let mut seen = BTreeSet::new();
    for (id, _) in roles(&corpus) {
        assert!(seen.insert(id), "two corpus documents with the id {id}");
    }
    let mut files = BTreeSet::new();
    let mut contents = BTreeSet::new();
    for asset in &corpus.assets {
        assert!(
            files.insert(asset.file.as_str()),
            "{} is listed twice",
            asset.file
        );
        AssetKind::of_file(&asset.file).expect("an images/ or files/ path");
        // Distinct bytes give distinct asset ids, so the n-th upload binds a
        // new `<assetDoc:n>`.
        assert!(
            contents.insert(read(&asset.file)),
            "{} repeats another asset's bytes",
            asset.file
        );
    }
    for (id, file) in pointed(&corpus) {
        assert!(
            files.contains(file.as_str()),
            "{id}: the pointer to {file} names no corpus asset"
        );
    }
    // Every document seeds: the setup steps build.
    super::seed::steps(&corpus).expect("the corpus seeds");
}

#[test]
fn corpus_assets_are_what_the_generator_writes() {
    let corpus = corpus();
    let listed: BTreeSet<&str> = corpus
        .assets
        .iter()
        .map(|asset| asset.file.as_str())
        .collect();
    let generated: BTreeSet<&str> = FILES.iter().map(|(file, _)| *file).collect();
    assert_eq!(
        listed, generated,
        "assets.toml and the generator list other files"
    );
    for (file, generate) in FILES {
        assert!(
            read(file) == generate().expect("generates"),
            "{DIR}/{file} differs from its generator: run `cargo xtask oracle corpus`"
        );
    }
}

/// The findings doc these probes' rows live in: the one home of the
/// `MIG-<n>` questions.
const FINDINGS: &str = "docs/research/migration.md";

/// The `MIG-<n>` ids the findings doc asks, from its question rows
/// (`| MIG-<n> | …`).
fn documented_questions() -> BTreeSet<String> {
    let path = root().join(FINDINGS);
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("reading {path}: {error}"));
    text.lines()
        .filter_map(|line| line.strip_prefix("| MIG-"))
        .filter_map(|rest| rest.split_once(' ').map(|(n, _)| format!("MIG-{n}")))
        .collect()
}

#[test]
fn probe_table_names_its_questions() {
    let probes = probes(&root()).expect("the migration probes build");
    let names: Vec<&str> = probes.iter().map(|probe| probe.name).collect();
    assert_eq!(names, ["migration-round-trip"]);
    let known = documented_questions();
    let named: BTreeSet<String> = probes[0]
        .settles
        .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
        .filter(|word| word.starts_with("MIG-"))
        .map(str::to_owned)
        .collect();
    assert!(!known.is_empty(), "{FINDINGS} asks no MIG question");
    assert_eq!(named, known, "the probe's questions are not {FINDINGS}'s");
}

/// One seed, three archives: the export, the raw export of the same
/// dataset, and the export of a dataset that imported exactly the first, so
/// MIG-1 and MIG-2 compare an import's output with its input.
#[test]
fn the_round_trip_keeps_its_input_and_its_output() {
    let probes = probes(&root()).expect("the migration probes build");
    let steps = &probes[0].steps;
    let keeps: Vec<(&str, &str)> = steps
        .iter()
        .filter_map(|step| step.cli()?.keeps.as_ref())
        .map(|archive| (archive.file.as_str(), archive.into.as_str()))
        .collect();
    let intos: Vec<&str> = keeps.iter().map(|(_, into)| *into).collect();
    assert_eq!(
        intos,
        [
            "migration/export",
            "migration/raw-export",
            "migration/round-trip"
        ]
    );
    let imports: Vec<&Vec<String>> = steps
        .iter()
        .filter_map(|step| step.cli())
        .map(|cli| &cli.sanity)
        .filter(|args| args.get(1).map(String::as_str) == Some("import"))
        .collect();
    assert_eq!(imports.len(), 1, "one import");
    assert_eq!(
        imports[0].get(2).map(String::as_str),
        Some(keeps[0].0),
        "the import reads the kept export"
    );
    // A failed import skips what reads its target: never an empty
    // round-trip archive recorded as the import's output.
    let gated: Vec<(&str, Option<Gate>, Option<Gate>)> = steps
        .iter()
        .filter(|step| step.gates.is_some() || step.needs.is_some())
        .map(|step| (step.note.as_str(), step.gates, step.needs))
        .collect();
    assert_eq!(
        gated,
        [
            (
                "export the seeded dataset, assets included: the import's input",
                Some(Gate::Export),
                None
            ),
            (
                "setup: the import's target dataset",
                Some(Gate::Target),
                Some(Gate::Export)
            ),
            (
                "import the kept export into the second dataset",
                Some(Gate::Import),
                Some(Gate::Target)
            ),
            ("the import's transactions", None, Some(Gate::Import)),
            ("export the imported dataset", None, Some(Gate::Import)),
            (
                "delete the import's target dataset",
                None,
                Some(Gate::Target)
            ),
        ]
    );
}

/// The pinned CLI finds no project without one (no `sanity.cli.ts` is in
/// its run directory): every `dataset` command names it.
#[test]
fn every_migration_cli_step_names_the_project() {
    for probe in probes(&root()).expect("the migration probes build") {
        for cli in probe.steps.iter().filter_map(|step| step.cli()) {
            assert!(
                cli.sanity
                    .windows(2)
                    .any(|pair| pair == ["--project", "<projectId>"]),
                "{}: sanity {} names no project",
                probe.name,
                cli.sanity.join(" ")
            );
        }
    }
}

/// The corpus is the one home of its documents: a seeding request names a
/// document by its id and the sha256 of its corpus line, never inline.
#[test]
fn seed_requests_name_corpus_documents_by_digest() {
    use sha2::Digest as _;

    let probes = probes(&root()).expect("the migration probes build");
    let shown = serde_json::to_string(&probes[0].steps).expect("serializes");
    assert!(
        shown.len() < 256 * 1024,
        "the probe's steps are {} bytes",
        shown.len()
    );
    let mut named = 0;
    for file in corpus::DOCUMENT_FILES {
        let text = String::from_utf8(read(file)).expect("UTF-8");
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let document: Map<String, Value> = serde_json::from_str(line).expect("JSON");
            let id = corpus::id(&document).expect("an id");
            if !matches!(corpus::role(id).expect("a role"), Role::Content(_)) {
                continue;
            }
            let digest = hex::encode(sha2::Sha256::digest(line.as_bytes()));
            let reference = format!("{{\"corpusDocument\":\"{id}\",\"sha256\":\"{digest}\"}}");
            assert!(shown.contains(&reference), "{id} is not named by digest");
            named += 1;
        }
    }
    assert!(named > 0, "no content document");
}
