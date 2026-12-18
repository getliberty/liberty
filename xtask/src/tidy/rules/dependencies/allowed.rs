//! The allowed internal dependency edges, declared once in the root manifest
//! under `[workspace.metadata.liberty]` and read via `cargo metadata`:
//! `allowed-deps` maps every member to the members it may depend on, and
//! `dep-rule-exempt` names the members outside the layering: binary-only
//! members (e.g. a bench), which nothing can depend on.

use std::collections::BTreeMap;

use cargo_metadata::Metadata;

/// The prefix the table leaves off internal crate names.
const INTERNAL_PREFIX: &str = "liberty-";

/// The test harness. Every other crate may take it as a dev-dependency only.
pub(super) const TESTKIT: &str = "testkit";

/// Where the table lives, for messages.
pub(super) const TABLE: &str = "[workspace.metadata.liberty.allowed-deps]";

/// A member's name in the table: without the `liberty-` prefix.
pub(super) fn short_name(package: &str) -> &str {
    package.strip_prefix(INTERNAL_PREFIX).unwrap_or(package)
}

/// The table plus the exempt members (full package names).
#[derive(Debug)]
pub(super) struct AllowedDeps {
    table: BTreeMap<String, Vec<String>>,
    exempt: Vec<String>,
}

impl AllowedDeps {
    /// Reads the table from the workspace metadata; `Err` explains what is wrong.
    pub(super) fn from_metadata(meta: &Metadata) -> Result<Self, String> {
        let liberty = meta.workspace_metadata.get("liberty");
        let table = liberty
            .and_then(|liberty| liberty.get("allowed-deps"))
            .ok_or_else(|| format!("the root Cargo.toml has no {TABLE} table"))?;
        let table = serde_json::from_value(table.clone())
            .map_err(|e| format!("{TABLE} must map crate names to lists of crate names: {e}"))?;
        let exempt = match liberty.and_then(|liberty| liberty.get("dep-rule-exempt")) {
            Some(list) => serde_json::from_value(list.clone()).map_err(|e| {
                format!("[workspace.metadata.liberty] dep-rule-exempt must list package names: {e}")
            })?,
            None => Vec::new(),
        };
        Ok(Self { table, exempt })
    }

    /// The members `short` may depend on; `None` when it has no row.
    pub(super) fn get(&self, short: &str) -> Option<&[String]> {
        self.table.get(short).map(Vec::as_slice)
    }

    /// Whether the member `package` is outside the layering.
    pub(super) fn is_exempt(&self, package: &str) -> bool {
        self.exempt.iter().any(|e| e == package)
    }

    /// The exempt package names, as listed.
    pub(super) fn exempt(&self) -> &[String] {
        &self.exempt
    }
}
