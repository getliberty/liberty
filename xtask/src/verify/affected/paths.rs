//! What one changed path asks `verify --affected` to run. Fail safe: a path
//! no row claims runs everything.

use super::graph::{Graph, Member};
use crate::suites::Registered;
use crate::tidy::BASELINE_PATH;

/// What a changed path selects.
#[derive(Clone, Copy)]
pub(super) enum Impact<'a> {
    /// The whole ladder, for this reason.
    Everything(&'static str),
    /// The registered suite whose runner the path belongs to.
    Runner(&'a Registered),
    /// The member crate that owns the path.
    Crate(&'a Member),
    /// Prose: tidy and typos on the file, nothing else.
    Docs,
    /// The tidy baseline: tidy over the whole tree, nothing else.
    TidyBaseline,
}

/// File names that run everything wherever they are: they change
/// dependencies, lints, formatting or features of every crate below them.
const MANIFESTS: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    ".clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
];

/// Why a manifest change runs everything.
const MANIFEST: &str =
    "a manifest, the lockfile or a clippy/rustfmt config changed (dependencies, lints, features)";

/// Why an xtask change outside a suite runner runs everything: the ladder,
/// tidy, reports and expectations judge every other change.
const LADDER: &str = "xtask outside a suite runner changed (the ladder itself)";

/// Why a path outside every row runs everything (config, CI, expectations,
/// coverage, toolchain, deploy files).
const UNMAPPED: &str = "the path is outside the affected map (config, CI, expectations, toolchain)";

/// Where prose lives: a change here is checked by tidy and typos only.
const DOCS_DIR: &str = "docs/";
const DOCS_EXTENSION: &str = ".md";

/// The impact of `path` (relative to the workspace root). Rows in order:
/// manifests, suite runners, the rest of xtask, member crates, prose, and
/// everything else.
pub(super) fn impact<'a>(path: &str, graph: &'a Graph, suites: &'a [Registered]) -> Impact<'a> {
    let file_name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    if MANIFESTS.contains(&file_name) {
        return Impact::Everything(MANIFEST);
    }
    if let Some(registered) = suites.iter().find(|r| below(path, r.runner)) {
        return Impact::Runner(registered);
    }
    let owner = graph.owner(path);
    if owner.is_some_and(|member| member.name == XTASK) {
        return Impact::Everything(LADDER);
    }
    if let Some(member) = owner {
        return Impact::Crate(member);
    }
    if path.starts_with(DOCS_DIR) || path.ends_with(DOCS_EXTENSION) {
        return Impact::Docs;
    }
    // The tidy baseline feeds tidy only, but a lowered count is judged
    // against every file it names, so it needs tidy over the whole tree.
    if path == BASELINE_PATH {
        return Impact::TidyBaseline;
    }
    Impact::Everything(UNMAPPED)
}

/// The xtask crate: only its suite runners are mapped narrowly.
pub(super) const XTASK: &str = "xtask";

fn below(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}
