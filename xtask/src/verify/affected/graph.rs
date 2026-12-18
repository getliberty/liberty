//! The workspace's crates, the directory each owns, and who depends on whom
//! (normal, dev and build edges between members, from `cargo metadata`,
//! plus the test reads of `reads::TEST_READS`).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use camino::Utf8Path;

use super::reads::TEST_READS;
use crate::workspace;

/// A workspace crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Member {
    pub(super) name: String,
    /// Its directory relative to the workspace root, without a trailing `/`.
    pub(super) dir: String,
    /// Whether it has a library target (`cargo test --doc` needs one).
    pub(super) has_lib: bool,
}

/// The members and, per member, the members that depend on it directly.
#[derive(Clone, Debug, Default)]
pub(super) struct Graph {
    members: Vec<Member>,
    dependents: BTreeMap<String, BTreeSet<String>>,
}

impl Graph {
    /// The graph of the workspace at `root`.
    pub(super) fn load(root: &Utf8Path) -> anyhow::Result<Self> {
        let metadata = workspace::metadata(root)?;
        let packages = metadata.workspace_packages();
        let members = packages
            .iter()
            .map(|package| {
                let manifest = &package.manifest_path;
                let dir = manifest
                    .parent()
                    .and_then(|dir| dir.strip_prefix(root).ok())
                    .with_context(|| format!("{manifest} is not below the workspace {root}"))?;
                let has_lib = package
                    .targets
                    .iter()
                    .any(|t| t.kind.iter().any(|k| k.to_string() == "lib"));
                Ok(Member {
                    name: package.name.to_string(),
                    dir: dir.as_str().to_owned(),
                    has_lib,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        for read in TEST_READS {
            for name in [read.reader, read.reads] {
                anyhow::ensure!(
                    members.iter().any(|m| m.name == name),
                    "TEST_READS names `{name}` ({}), which is not a workspace crate",
                    read.test
                );
            }
            anyhow::ensure!(
                root.join(read.test).is_file(),
                "TEST_READS names the test {}, which does not exist; update xtask/src/verify/affected/reads.rs",
                read.test
            );
        }
        let edges = packages.iter().flat_map(|package| {
            package
                .dependencies
                .iter()
                .filter(|dep| dep.path.is_some())
                .map(|dep| (dep.name.clone(), package.name.to_string()))
        });
        let reads = TEST_READS
            .iter()
            .map(|read| (read.reads.to_owned(), read.reader.to_owned()));
        Ok(Self::new(members, edges.chain(reads)))
    }

    /// A graph of `members` with `(dependency, dependent)` edges; edges to
    /// crates outside `members` are dropped.
    pub(super) fn new(
        members: Vec<Member>,
        edges: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let known: BTreeSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
        let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (dependency, dependent) in edges {
            if known.contains(dependency.as_str()) && known.contains(dependent.as_str()) {
                dependents.entry(dependency).or_default().insert(dependent);
            }
        }
        Self {
            members,
            dependents,
        }
    }

    /// The member whose directory holds `path` (the deepest one: `fuzz`
    /// inside a crate is its own member).
    pub(super) fn owner(&self, path: &str) -> Option<&Member> {
        self.members
            .iter()
            .filter(|m| path.starts_with(&format!("{}/", m.dir)))
            .max_by_key(|m| m.dir.len())
    }

    pub(super) fn member(&self, name: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.name == name)
    }

    /// Every member outside `changed` that depends on one of them, directly
    /// or not, with the member it was reached through. `O(V + E)`.
    pub(super) fn dependents(&self, changed: &BTreeSet<String>) -> BTreeMap<String, String> {
        let mut reached = BTreeMap::new();
        let mut queue: Vec<&str> = changed.iter().map(String::as_str).collect();
        while let Some(name) = queue.pop() {
            for dependent in self.dependents.get(name).into_iter().flatten() {
                if !changed.contains(dependent) && !reached.contains_key(dependent) {
                    reached.insert(dependent.clone(), name.to_owned());
                    queue.push(dependent);
                }
            }
        }
        reached
    }
}
