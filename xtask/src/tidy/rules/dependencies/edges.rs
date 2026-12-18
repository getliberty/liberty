//! The dependency rule: every workspace member has a row in the allowed-deps
//! table (or is exempt), edges between members only as that table lists, the
//! testkit as a dev-dependency only, and the I/O-free crates free of I/O, also
//! through the members they depend on.

use std::collections::{BTreeMap, BTreeSet};

use cargo_metadata::{DependencyKind, Metadata, Package, Target};

use super::allowed::{AllowedDeps, TABLE, TESTKIT, short_name};
use super::gated::check_gated_features;
use super::manifest::relative;
use crate::tidy::rules::workspace::is_marked_io_free;
use crate::tidy::{Finding, Rule};

/// Crates that must stay free of async runtimes and I/O (besides those marked
/// `[package.metadata.liberty] io-free = true`) ...
const IO_FREE: &[&str] = &["liberty-core", "liberty-groq", "liberty-mendoza"];

/// ... and the crates that would bring them in.
const IO_CRATES: &[&str] = &[
    "tokio",
    "sqlx",
    "axum",
    "hyper",
    "reqwest",
    "ureq",
    "object_store",
];

/// Checks every member's dependencies against the allowed-deps table.
pub(super) fn check_dependency_rule(meta: &Metadata) -> Vec<Finding> {
    let allowed = match AllowedDeps::from_metadata(meta) {
        Ok(allowed) => allowed,
        Err(message) => return vec![Finding::error("Cargo.toml", Rule::DependencyEdge, message)],
    };
    let members: BTreeMap<&str, &Package> = meta
        .workspace_packages()
        .into_iter()
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut findings = check_exemptions(&allowed, &members);
    for (&name, package) in &members {
        if allowed.is_exempt(name) {
            continue;
        }
        let short = short_name(name);
        let manifest = relative(meta, &package.manifest_path);
        let Some(row) = allowed.get(short) else {
            findings.push(Finding::error(
                &manifest,
                Rule::DependencyEdge,
                format!("`{short}` has no row in {TABLE} of the root Cargo.toml, nor is it in dep-rule-exempt"),
            ));
            continue;
        };
        for dep in package
            .dependencies
            .iter()
            .filter(|d| members.contains_key(d.name.as_str()))
        {
            let dep_short = short_name(&dep.name);
            let dev = dep.kind == DependencyKind::Development;
            // A dev-dependency on itself only turns on the member's own
            // test features (e.g. mendoza's `testing`): no edge between
            // members. A normal self-dependency is a cycle cargo rejects.
            if dev && dep.name == name {
                continue;
            }
            let problem = if dep_short == TESTKIT && short != TESTKIT {
                (!dev).then(|| format!("`{short}` may take `{TESTKIT}` only as a dev-dependency"))
            } else {
                (!row.iter().any(|a| a == dep_short)).then(|| {
                    format!(
                        "`{short}` may not depend on `{dep_short}`; {TABLE} allows [{}]",
                        row.join(", ")
                    )
                })
            };
            if let Some(message) = problem {
                findings.push(Finding::error(&manifest, Rule::DependencyEdge, message));
            }
        }
    }
    findings.extend(check_io_free(meta, &members));
    findings.extend(check_gated_features(meta, &members));
    findings
}

/// Every exempt name must be a member without a library target (nothing can
/// depend on it) and without a row in the table.
fn check_exemptions(allowed: &AllowedDeps, members: &BTreeMap<&str, &Package>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for name in allowed.exempt() {
        let problem = match members.get(name.as_str()) {
            None => "is not a workspace member",
            Some(_) if allowed.get(short_name(name)).is_some() => {
                "also has a row in the allowed-deps table"
            }
            Some(package) if package.targets.iter().any(is_library) => {
                "has a library target, so others could depend on it; give it a row instead"
            }
            Some(_) => continue,
        };
        findings.push(Finding::error(
            "Cargo.toml",
            Rule::DependencyEdge,
            format!("dep-rule-exempt lists `{name}`, which {problem}"),
        ));
    }
    findings
}

fn is_library(target: &Target) -> bool {
    target.is_lib()
        || target.is_rlib()
        || target.is_dylib()
        || target.is_cdylib()
        || target.is_staticlib()
        || target.is_proc_macro()
}

/// Each I/O-free member, with every member it reaches through non-dev
/// dependencies, must not depend on an I/O crate.
fn check_io_free(meta: &Metadata, members: &BTreeMap<&str, &Package>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let marked = members
        .iter()
        .filter(|(name, package)| is_marked_io_free(package) && !IO_FREE.contains(name))
        .map(|(name, _)| *name);
    for name in IO_FREE.iter().copied().chain(marked) {
        let Some(package) = members.get(name) else {
            continue;
        };
        let mut reached = BTreeSet::from([name]);
        let mut queue = vec![name];
        while let Some(current) = queue.pop() {
            for dep in runtime_deps(members[current]) {
                if IO_CRATES.contains(&dep) {
                    let via = if current == name {
                        String::new()
                    } else {
                        format!(" (via `{current}`)")
                    };
                    findings.push(Finding::error(
                        relative(meta, &package.manifest_path),
                        Rule::IoFreeCrate,
                        format!(
                            "`{name}` must stay free of async and I/O, but depends on `{dep}`{via}"
                        ),
                    ));
                } else if members.contains_key(dep) && reached.insert(dep) {
                    queue.push(dep);
                }
            }
        }
    }
    findings
}

/// The names of `package`'s normal and build dependencies.
fn runtime_deps(package: &Package) -> impl Iterator<Item = &str> {
    package
        .dependencies
        .iter()
        .filter(|d| d.kind != DependencyKind::Development)
        .map(|d| d.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::super::fixture::workspace;
    use super::check_dependency_rule;
    use crate::tidy::Rule;

    fn path(name: &str) -> String {
        format!("{name} = {{ path = \"../{name}\" }}")
    }

    fn rules_and_messages(crates: &[(&str, &str)]) -> Vec<(Rule, String)> {
        let (_dir, metadata) = workspace(crates);
        check_dependency_rule(&metadata)
            .into_iter()
            .map(|e| (e.rule, e.message))
            .collect()
    }

    #[test]
    fn dependency_rule_accepts_table_edges() {
        let mutate = path("liberty-mutate");
        let errors = rules_and_messages(&[
            ("liberty-core", ""),
            ("liberty-groq", &path("liberty-core")),
            ("liberty-mutate", &path("liberty-core")),
            ("liberty-store", &mutate),
        ]);
        assert_eq!(errors, vec![]);
    }

    /// The importer (M6, decision `2026-12-12-m6-import-homes-and-dependencies`)
    /// sits above the services it reuses and below the HTTP surface.
    #[test]
    fn import_crate_depends_only_on_allowed() {
        let deps = |names: &[&str]| -> String { names.iter().map(|n| path(n) + "\n").collect() };
        let allowed = deps(&[
            "liberty-core",
            "liberty-value",
            "liberty-mutate",
            "liberty-store",
            "liberty-assets",
        ]);
        let with_api = allowed.clone() + &path("liberty-api");
        let below = [
            ("liberty-core", String::new()),
            ("liberty-value", String::new()),
            ("liberty-mutate", deps(&["liberty-core", "liberty-value"])),
            ("liberty-store", deps(&["liberty-core", "liberty-mutate"])),
            ("liberty-assets", deps(&["liberty-core", "liberty-store"])),
            ("liberty-api", String::new()),
        ];
        let run = |import: &str| {
            let mut crates: Vec<(&str, &str)> =
                below.iter().map(|(n, d)| (*n, d.as_str())).collect();
            crates.push(("liberty-import", import));
            rules_and_messages(&crates)
        };
        assert_eq!(run(&allowed), vec![]);
        let errors = run(&with_api);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Rule::DependencyEdge);
        assert!(errors[0].1.contains("`import` may not depend on `api`"));
    }

    #[test]
    fn dependency_rule_rejects_upward_edge() {
        let errors =
            rules_and_messages(&[("liberty-core", &path("liberty-api")), ("liberty-api", "")]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Rule::DependencyEdge);
        assert!(errors[0].1.contains("`core` may not depend on `api`"));
    }

    #[test]
    fn dependency_rule_rejects_edge_missing_from_table() {
        let errors = rules_and_messages(&[
            ("liberty-mendoza", ""),
            ("liberty-wire", &path("liberty-mendoza")),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].1.contains("may not depend on `mendoza`"));
    }

    #[test]
    fn testkit_may_not_depend_on_listen() {
        let errors = rules_and_messages(&[
            ("liberty-listen", ""),
            ("liberty-testkit", &path("liberty-listen")),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].1.contains("may not depend on `listen`"));
    }

    #[test]
    fn testkit_is_a_dev_dependency_only() {
        let normal = rules_and_messages(&[
            ("liberty-testkit", ""),
            ("liberty-store", &path("liberty-testkit")),
        ]);
        assert_eq!(normal.len(), 1, "{normal:?}");
        assert!(normal[0].1.contains("only as a dev-dependency"));

        let dev = format!("\n[dev-dependencies]\n{}", path("liberty-testkit"));
        assert_eq!(
            rules_and_messages(&[("liberty-testkit", ""), ("liberty-store", &dev)]),
            vec![]
        );
    }

    #[test]
    fn a_self_dev_dependency_for_test_features_is_no_edge() {
        let body = "\n[features]\ntesting = []\n\n[dev-dependencies]\nliberty-mendoza = { path = \".\", features = [\"testing\"] }";
        assert_eq!(rules_and_messages(&[("liberty-mendoza", body)]), vec![]);
    }

    #[test]
    fn a_dev_dependency_on_another_member_is_still_checked() {
        let mendoza = "\n[features]\ntesting = []";
        let dev = "\n[dev-dependencies]\nliberty-mendoza = { path = \"../liberty-mendoza\" }";
        let errors = rules_and_messages(&[("liberty-mendoza", mendoza), ("liberty-wire", dev)]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Rule::DependencyEdge);
        assert!(errors[0].1.contains("`wire` may not depend on `mendoza`"));
    }

    #[test]
    fn unlisted_internal_crate_is_rejected() {
        let errors = rules_and_messages(&[("liberty-extra", "")]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].1.contains("no row"));
    }

    #[test]
    fn io_free_crates_reject_tokio() {
        let errors = rules_and_messages(&[("liberty-groq", "tokio = \"1\"")]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Rule::IoFreeCrate);
        assert!(errors[0].1.contains("tokio"));
    }

    #[test]
    fn crates_marked_io_free_reject_tokio() {
        let marked = "tokio = \"1\"\n\n[package.metadata.liberty]\nio-free = true";
        let errors = rules_and_messages(&[("liberty-wire", marked)]);
        let io: Vec<_> = errors.iter().filter(|e| e.0 == Rule::IoFreeCrate).collect();
        assert_eq!(io.len(), 1, "{errors:?}");
        assert!(io[0].1.contains("`liberty-wire`"));

        let unmarked = rules_and_messages(&[("liberty-wire", "tokio = \"1\"")]);
        assert!(unmarked.iter().all(|e| e.0 != Rule::IoFreeCrate));
    }

    #[test]
    fn missing_table_is_reported() {
        let (_dir, metadata) =
            super::super::fixture::workspace_with_metadata("", &[("liberty-core", "")]);
        let findings = check_dependency_rule(&metadata);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("allowed-deps"));
    }

    #[test]
    fn members_without_the_prefix_are_checked_too() {
        let errors = rules_and_messages(&[("helper", ""), ("liberty-core", &path("helper"))]);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors
                .iter()
                .any(|e| e.1.contains("`core` may not depend on `helper`"))
        );
        assert!(errors.iter().any(|e| e.1.contains("`helper` has no row")));
    }

    #[test]
    fn io_free_rule_is_transitive() {
        let errors = rules_and_messages(&[
            ("liberty-core", "tokio = \"1\""),
            ("liberty-groq", &path("liberty-core")),
        ]);
        let io: Vec<_> = errors.iter().filter(|e| e.0 == Rule::IoFreeCrate).collect();
        assert_eq!(io.len(), 2, "{errors:?}");
        assert!(
            io.iter()
                .any(|e| e.1.contains("`liberty-groq`") && e.1.contains("via `liberty-core`"))
        );
    }

    #[test]
    fn exempt_members_are_skipped_but_not_depended_on() {
        let errors = rules_and_messages(&[
            ("read-path", &path("liberty-core")),
            ("liberty-core", ""),
            ("liberty-groq", &path("read-path")),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].1.contains("`groq` may not depend on `read-path`"));
    }

    #[test]
    fn exemptions_need_a_binary_only_member_without_a_row() {
        let metadata = "[workspace.metadata.liberty]\ndep-rule-exempt = [\"ghost\", \"liberty-core\", \"lib-crate\"]\n\n[workspace.metadata.liberty.allowed-deps]\ncore = []\n";
        let (_dir, metadata) = super::super::fixture::workspace_with_metadata(
            metadata,
            &[("liberty-core", ""), ("lib-crate", "")],
        );
        let messages: Vec<String> = check_dependency_rule(&metadata)
            .into_iter()
            .map(|f| f.message)
            .collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert!(messages[0].contains("`ghost`, which is not a workspace member"));
        assert!(messages[1].contains("`liberty-core`, which also has a row"));
        assert!(messages[2].contains("`lib-crate`, which has a library target"));
    }
}
