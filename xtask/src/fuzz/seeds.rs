//! Which fixtures seed which fuzz target. Each seed is a file named by the
//! SHA-256 of its bytes, so a re-run rewrites the same files and a
//! duplicate input is one seed.

use std::collections::BTreeSet;

use anyhow::Context as _;
use camino::Utf8Path;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::suites::{GroqSuite, RunContext};

/// Recorded `applyPatch(left, patch)` calls of mendoza-js, one
/// `{"left", "patch", …}` object per line: already a `mendoza_apply` input.
const MENDOZA_JS: &str = "crates/liberty-mendoza/tests/fixtures/mendoza-js-apply.jsonl";
/// Document pairs with the Go encoder's patch and reverse patch.
const MENDOZA_GO: &str = "crates/liberty-mendoza/tests/fixtures/go-patches.json";
/// `{"cases": [{"doc", "patch", …}]}` files of `@sanity/mutator` results.
const MUTATE_CASES: [&str; 2] = [
    "crates/liberty-mutate/tests/fixtures/differential.json",
    "crates/liberty-mutate/tests/fixtures/differential_random.json",
];
/// `@sanity/mutator`'s patch examples, grouped by operation:
/// `{"<group>": [{"before", "patch", …}]}`.
const MUTATE_EXAMPLES: &str = "crates/liberty-mutate/tests/fixtures/patch_examples.json";

/// The seeded targets, as `fuzz/Cargo.toml` names them.
const GROQ_PARSE: &str = "groq_parse";
const MENDOZA_APPLY: &str = "mendoza_apply";
const MUTATE_REQUEST: &str = "mutate_request";
const VALUE_JSON: &str = "value_json";

/// The seeds of one fuzz target (a `[[bin]]` of `fuzz/Cargo.toml`).
pub(super) struct Corpus {
    pub(super) target: &'static str,
    inputs: BTreeSet<Vec<u8>>,
}

impl Corpus {
    /// Writes the seeds into `fuzz/corpus/<target>/` under `root`, next to
    /// whatever the fuzzer has added there; returns how many there are.
    pub(super) fn write(&self, root: &Utf8Path) -> anyhow::Result<usize> {
        let dir = root.join("fuzz/corpus").join(self.target);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {dir}"))?;
        for input in &self.inputs {
            let path = dir.join(hex::encode(Sha256::digest(input)));
            std::fs::write(&path, input).with_context(|| format!("writing {path}"))?;
        }
        Ok(self.inputs.len())
    }
}

/// Every target's seeds. The GROQ seeds need the pinned groq-suite
/// checkout (`cargo xtask fetch`).
pub(super) fn corpora(ctx: &RunContext) -> anyhow::Result<Vec<Corpus>> {
    let root = &ctx.workspace_root;
    let queries = GroqSuite::queries(ctx)
        .context("reading the groq-suite queries (run `cargo xtask fetch` first)")?;
    let mendoza = mendoza_inputs(root)?;
    let mutate = mutate_bodies(root)?;
    let bodies = mendoza.iter().chain(&mutate).map(to_bytes).collect();
    Ok(vec![
        Corpus {
            target: GROQ_PARSE,
            inputs: queries.into_iter().map(String::into_bytes).collect(),
        },
        Corpus {
            target: MENDOZA_APPLY,
            inputs: mendoza.iter().map(to_bytes).collect(),
        },
        Corpus {
            target: MUTATE_REQUEST,
            inputs: mutate.iter().map(to_bytes).collect(),
        },
        Corpus {
            target: VALUE_JSON,
            inputs: bodies,
        },
    ])
}

fn to_bytes(value: &Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn read_json(root: &Utf8Path, path: &str) -> anyhow::Result<Value> {
    let path = root.join(path);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {path}"))
}

/// `{"left", "patch"}` inputs: every mendoza-js call, and both directions
/// of every Go pair.
fn mendoza_inputs(root: &Utf8Path) -> anyhow::Result<Vec<Value>> {
    let path = root.join(MENDOZA_JS);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let mut inputs = text
        .lines()
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str(line).with_context(|| format!("{path}:{}", index + 1))
        })
        .collect::<anyhow::Result<Vec<Value>>>()?;
    for pair in array(&read_json(root, MENDOZA_GO)?, MENDOZA_GO)? {
        let at = |name| field(pair, name, MENDOZA_GO);
        inputs.push(json!({"left": at("left")?, "patch": at("patch")?}));
        inputs.push(json!({"left": at("right")?, "patch": at("reverse")?}));
    }
    Ok(inputs)
}

/// `/mutate` bodies: each fixture document created, then patched.
fn mutate_bodies(root: &Utf8Path) -> anyhow::Result<Vec<Value>> {
    let mut bodies = Vec::new();
    for file in MUTATE_CASES {
        for case in array(field(&read_json(root, file)?, "cases", file)?, file)? {
            bodies.push(body(field(case, "doc", file)?, field(case, "patch", file)?));
        }
    }
    let examples = read_json(root, MUTATE_EXAMPLES)?;
    let groups = examples
        .as_object()
        .with_context(|| format!("{MUTATE_EXAMPLES} is not an object"))?;
    for example in groups.values().filter_map(Value::as_array).flatten() {
        let at = |name| field(example, name, MUTATE_EXAMPLES);
        bodies.push(body(at("before")?, at("patch")?));
    }
    Ok(bodies)
}

/// `value[name]`, or an error naming `file` and the field: a missing field
/// means the fixture's shape changed, and must never become a `null` seed (a
/// `null` that is present is a real value).
fn field<'a>(value: &'a Value, name: &str, file: &str) -> anyhow::Result<&'a Value> {
    value
        .get(name)
        .with_context(|| format!("{file}: a case has no `{name}` field"))
}

/// A body creating `doc` and then patching it: `patch` is one patch or an
/// array of them (one `patch` mutation each). A `doc` without `_id` gets
/// the first patch's `id`, so the patches apply.
fn body(doc: &Value, patch: &Value) -> Value {
    let patches = patch
        .as_array()
        .map_or_else(|| vec![patch.clone()], Clone::clone);
    let mut doc = doc.clone();
    if let (Some(fields), Some(id)) = (
        doc.as_object_mut(),
        patches.first().and_then(|p| p.get("id")),
    ) && !fields.contains_key("_id")
    {
        fields.insert("_id".to_owned(), id.clone());
    }
    let mut mutations = vec![json!({"createOrReplace": doc})];
    mutations.extend(patches.into_iter().map(|patch| json!({"patch": patch})));
    json!({"mutations": mutations})
}

fn array<'a>(value: &'a Value, file: &str) -> anyhow::Result<&'a Vec<Value>> {
    value
        .as_array()
        .with_context(|| format!("{file}: expected an array of cases"))
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{
        GROQ_PARSE, MENDOZA_APPLY, MENDOZA_GO, MENDOZA_JS, MUTATE_CASES, MUTATE_EXAMPLES,
        MUTATE_REQUEST, VALUE_JSON, mendoza_inputs, mutate_bodies,
    };
    use crate::workspace;

    /// A fixture whose shape changed fails here, not as an empty corpus.
    #[test]
    fn the_fixtures_read_as_seeds() {
        let root = workspace::root().expect("workspace root");
        let mendoza = mendoza_inputs(&root).expect("mendoza fixtures");
        assert!(mendoza.iter().all(|input| input["patch"].is_array()));
        let mutate = mutate_bodies(&root).expect("mutate fixtures");
        assert!(mutate.iter().all(|body| {
            let mutations = body["mutations"].as_array().expect("an array");
            mutations.len() > 1
                && mutations[0]["createOrReplace"].is_object()
                && mutations[1..].iter().all(|m| m["patch"].is_object())
        }));
    }

    /// A root holding `files`, each `(path, text)`.
    fn root_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("temp dir");
        for (path, text) in files {
            let path = tmp.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
            std::fs::write(path, text).expect("fixture");
        }
        tmp
    }

    fn utf8(tmp: &tempfile::TempDir) -> &Utf8Path {
        Utf8Path::from_path(tmp.path()).expect("utf-8 temp dir")
    }

    /// A missing field is a changed fixture, never a `null` seed; a present
    /// `null` (the Go pairs' null documents) stays a real value.
    #[test]
    fn a_case_without_a_field_is_an_error_naming_it() {
        let go = r#"[{"left": null, "right": {}, "reverse": []}]"#;
        let tmp = root_with(&[(MENDOZA_JS, ""), (MENDOZA_GO, go)]);
        let error = mendoza_inputs(utf8(&tmp)).expect_err("`patch` is missing");
        assert!(format!("{error:#}").contains("`patch`"), "{error:#}");

        let cases = r#"{"cases": [{"patch": {"id": "a"}}]}"#;
        let tmp = root_with(&[
            (MUTATE_CASES[0], cases),
            (MUTATE_CASES[1], r#"{"cases": []}"#),
            (MUTATE_EXAMPLES, "{}"),
        ]);
        let error = mutate_bodies(utf8(&tmp)).expect_err("`doc` is missing");
        assert!(format!("{error:#}").contains("`doc`"), "{error:#}");
    }

    #[test]
    fn every_seeded_target_is_a_fuzz_target() {
        let root = workspace::root().expect("workspace root");
        let manifest =
            std::fs::read_to_string(root.join("fuzz/Cargo.toml")).expect("fuzz manifest");
        for target in [GROQ_PARSE, MENDOZA_APPLY, MUTATE_REQUEST, VALUE_JSON] {
            assert!(
                manifest.contains(&format!("name = \"{target}\"")),
                "{target}"
            );
        }
    }
}
