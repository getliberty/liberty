//! Gated features: a member's test hooks or migration shims, which product
//! code of other members must not turn on. Each gate says which tests may
//! (only the member's own self dev-dependency, or any dev-dependency: a
//! dev-dependency's features never reach a product build), and which
//! members still migrate off it, each with how and by whom it is removed.

use std::collections::{BTreeMap, BTreeSet};

use cargo_metadata::{DependencyKind, Metadata, Package};

use super::manifest::relative;
use crate::tidy::{Finding, Rule};

/// Which dev-dependencies may enable a gated feature.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tests {
    /// Only the member's own dev-dependency on itself: test hooks stay
    /// private to the member's own tests and benches.
    Own,
    /// Any dev-dependency: the feature only has to stay out of product code.
    Any,
}

/// A member still enabling a gated feature in product code, and its exit.
struct Migrating {
    krate: &'static str,
    /// The task that removes the enable, and where it is tracked.
    removal: &'static str,
}

/// A gated feature of a member.
struct Gate {
    krate: &'static str,
    feature: &'static str,
    tests: Tests,
    /// The members whose product code may enable it, for good: the one
    /// front end a capability belongs to.
    products: &'static [&'static str],
    migrating: &'static [Migrating],
}

const GATES: &[Gate] = &[
    Gate {
        krate: "liberty-mendoza",
        feature: "testing",
        tests: Tests::Own,
        products: &[],
        migrating: &[],
    },
    // The local operator holds every grant: only the `liberty` CLI's crate
    // may build its call context (liberty-manage `principal/credential.rs`).
    Gate {
        krate: "liberty-manage",
        feature: "local-cli",
        tests: Tests::Own,
        products: &["liberty-server"],
        migrating: &[],
    },
    // A principal without the resolver: liberty-manage's own tests only.
    Gate {
        krate: "liberty-manage",
        feature: "testing",
        tests: Tests::Own,
        products: &[],
        migrating: &[],
    },
    Gate {
        krate: "liberty-value",
        feature: "serde_json_convert",
        tests: Tests::Any,
        products: &[],
        migrating: &[Migrating {
            krate: "liberty-mendoza",
            removal: "migration steps 3-5 (docs/research/document-value-type.md §7) remove \
                      `Patch::from_json`/`to_json`; owner M2 store on liberty-value; \
                      code audit 2026-12-03 row 35",
        }],
    },
];

/// An error for every gated feature a member enables other than through its
/// own self dev-dependency: in a dependency's `features`, or in its
/// `[features]` table (`crate/feature`, `crate?/feature`).
pub(super) fn check_gated_features(
    meta: &Metadata,
    members: &BTreeMap<&str, &Package>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut still_migrating = BTreeSet::new();
    for (&name, package) in members {
        let enables = dependency_enables(name, package)
            .into_iter()
            .chain(feature_enables(package));
        for (gate, how) in enables {
            if gate.products.contains(&name) {
                continue;
            }
            if gate.migrating.iter().any(|m| m.krate == name) {
                still_migrating.insert((gate.krate, gate.feature, name));
            } else {
                findings.push(Finding::error(
                    relative(meta, &package.manifest_path),
                    Rule::GatedFeature,
                    format!(
                        "`{name}` enables `{}/{}` {how}; product code must not (only {}{})",
                        gate.krate,
                        gate.feature,
                        match gate.tests {
                            Tests::Own =>
                                format!("`{}`'s own dev-dependency on itself may", gate.krate),
                            Tests::Any => "a dev-dependency may".to_owned(),
                        },
                        gate.products
                            .iter()
                            .flat_map(|product| [", and `", product, "`"])
                            .collect::<String>(),
                    ),
                ));
            }
        }
    }
    findings.extend(finished_migrations(members, &still_migrating));
    findings
}

/// The gates member `name` enables through a dependency's `features`, other
/// than as the gate allows for tests, each with how.
fn dependency_enables(name: &str, package: &Package) -> Vec<(&'static Gate, String)> {
    let mut enables = Vec::new();
    for dep in &package.dependencies {
        let dev = dep.kind == DependencyKind::Development;
        let allowed = |gate: &&Gate| match gate.tests {
            Tests::Own => dev && dep.name == name,
            Tests::Any => dev,
        };
        for gate in GATES.iter().filter(|g| g.krate == dep.name && !allowed(g)) {
            if dep.features.iter().any(|f| f == gate.feature) {
                enables.push((gate, format!("in its `{}` dependency", dep.name)));
            }
        }
    }
    enables
}

/// The gates `package` enables through its `[features]` table
/// (`crate/feature`, `crate?/feature`), each with how.
fn feature_enables(package: &Package) -> Vec<(&'static Gate, String)> {
    // A `[features]` entry names a dependency by its key, which a
    // `package = …` rename makes differ from the crate name.
    let crate_of: BTreeMap<&str, &str> = package
        .dependencies
        .iter()
        .map(|dep| {
            (
                dep.rename.as_deref().unwrap_or(&dep.name),
                dep.name.as_str(),
            )
        })
        .collect();
    let mut enables = Vec::new();
    for (feature, items) in &package.features {
        for item in items {
            let Some((key, enabled)) = item.split_once('/') else {
                continue;
            };
            let key = key.trim_end_matches('?');
            let krate = crate_of.get(key).copied().unwrap_or(key);
            for gate in GATES
                .iter()
                .filter(|g| g.krate == krate && g.feature == enabled)
            {
                enables.push((gate, format!("through its feature `{feature}`")));
            }
        }
    }
    enables
}

/// An error for every migrating entry whose member no longer enables the
/// feature: the list only shrinks, so the entry must go.
fn finished_migrations(
    members: &BTreeMap<&str, &Package>,
    still_migrating: &BTreeSet<(&str, &str, &str)>,
) -> Vec<Finding> {
    GATES
        .iter()
        .filter(|gate| members.contains_key(gate.krate))
        .flat_map(|gate| gate.migrating.iter().map(move |m| (gate, m)))
        .filter(|(gate, m)| {
            members.contains_key(m.krate)
                && !still_migrating.contains(&(gate.krate, gate.feature, m.krate))
        })
        .map(|(gate, m)| {
            Finding::error(
                GATES_PATH,
                Rule::GatedFeature,
                format!(
                    "`{}` no longer enables `{}/{}`: remove it from the migrating list (done: {})",
                    m.krate, gate.krate, gate.feature, m.removal
                ),
            )
        })
        .collect()
}

/// This file, where [`GATES`] lives.
const GATES_PATH: &str = "xtask/src/tidy/rules/dependencies/gated.rs";

#[cfg(test)]
mod tests {
    use super::super::edges::check_dependency_rule;
    use super::super::fixture::workspace;
    use crate::tidy::Rule;

    fn gated(crates: &[(&str, &str)]) -> Vec<String> {
        let (_dir, metadata) = workspace(crates);
        check_dependency_rule(&metadata)
            .into_iter()
            .filter(|f| f.rule == Rule::GatedFeature)
            .map(|f| f.message)
            .collect()
    }

    const MENDOZA: (&str, &str) = (
        "liberty-mendoza",
        "\n[features]\ntesting = []\n\n[dev-dependencies]\nliberty-mendoza = { path = \".\", features = [\"testing\"] }",
    );

    #[test]
    fn only_the_crates_own_dev_dependency_may_enable_it() {
        assert_eq!(gated(&[MENDOZA]), Vec::<String>::new());
        let dev = "\n[dev-dependencies]\nliberty-mendoza = { path = \"../liberty-mendoza\", features = [\"testing\"] }";
        let found = gated(&[MENDOZA, ("liberty-store", dev)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("`liberty-store` enables `liberty-mendoza/testing`"));
    }

    #[test]
    fn a_feature_table_may_not_forward_it() {
        let forward = "liberty-mendoza = { path = \"../liberty-mendoza\", optional = true }\n\n[features]\nhooks = [\"liberty-mendoza?/testing\"]";
        let found = gated(&[MENDOZA, ("liberty-store", forward)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("through its feature `hooks`"),
            "{found:?}"
        );
    }

    #[test]
    fn a_dev_dependency_may_enable_a_product_only_gate() {
        let value = ("liberty-value", "\n[features]\nserde_json_convert = []");
        let dev = "\n[dev-dependencies]\nliberty-value = { path = \"../liberty-value\", features = [\"serde_json_convert\"] }";
        assert_eq!(
            gated(&[value, ("liberty-store", dev)]),
            Vec::<String>::new()
        );
        let product =
            "liberty-value = { path = \"../liberty-value\", features = [\"serde_json_convert\"] }";
        let found = gated(&[value, ("liberty-store", product)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("only a dev-dependency may"), "{found:?}");
    }

    #[test]
    fn only_the_named_product_may_enable_the_local_operator() {
        let manage = (
            "liberty-manage",
            "\n[features]\nlocal-cli = []\ntesting = []\n\n[dev-dependencies]\nliberty-manage = { path = \".\", features = [\"local-cli\", \"testing\"] }",
        );
        let enable =
            "liberty-manage = { path = \"../liberty-manage\", features = [\"local-cli\"] }";
        assert_eq!(
            gated(&[manage, ("liberty-server", enable)]),
            Vec::<String>::new()
        );
        let found = gated(&[manage, ("liberty-mcp", enable)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("`liberty-mcp` enables `liberty-manage/local-cli`")
                && found[0].contains("and `liberty-server`"),
            "{found:?}"
        );
        let testing = "liberty-manage = { path = \"../liberty-manage\", features = [\"testing\"] }";
        let found = gated(&[manage, ("liberty-server", testing)]);
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn a_finished_migration_must_leave_the_list() {
        let value = ("liberty-value", "\n[features]\nserde_json_convert = []");
        let found = gated(&[MENDOZA, value]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0]
                .contains("`liberty-mendoza` no longer enables `liberty-value/serde_json_convert`"),
            "{found:?}"
        );
    }

    #[test]
    fn renaming_the_dependency_does_not_hide_it() {
        let renamed = "m = { package = \"liberty-mendoza\", path = \"../liberty-mendoza\", optional = true }\n\n[features]\nx = [\"m/testing\"]";
        let found = gated(&[MENDOZA, ("liberty-store", renamed)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("through its feature `x`"), "{found:?}");
    }
}
