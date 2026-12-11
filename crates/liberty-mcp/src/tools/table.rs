//! [`ToolTable`]: built once from the catalog; the tool list and the name
//! index every call is dispatched through.

use std::sync::Arc;

use foldhash::HashMap;
use liberty_manage::{CatalogEntry, Command, Effect, FrontEnd, organizations, projects};
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::Value;

use super::name::{is_portable, tool_name};
use super::schema;
use crate::error::Error;
use crate::server::{DiscoveryScope, ToolSet};

/// Every MCP tool in catalog order, its catalog row, and the name index.
#[derive(Debug)]
pub(crate) struct ToolTable {
    tools: Arc<[Tool]>,
    entries: Vec<&'static CatalogEntry>,
    by_name: HashMap<String, usize>,
}

impl DiscoveryScope {
    fn offers(&self, entry: &CatalogEntry) -> bool {
        // Admin discovery follows the console's explicit read allowlist.
        // An operation must separately be offered to MCP.
        if matches!(self, Self::Admin) {
            return entry.exposure().offers(FrontEnd::Mcp) && entry.is_console_read();
        }
        if !entry.is_implemented() {
            return false;
        }
        let exposure = entry.exposure();
        if exposure.offers(FrontEnd::ProjectContent) {
            return matches!(self, Self::ProjectContent(_) | Self::GrantedProject);
        }
        if entry.effect() != Effect::Read {
            return false;
        }
        if exposure.offers(FrontEnd::LinkedDiscovery) {
            return matches!(self, Self::LinkedProjects);
        }
        let directory_reads = [
            organizations::List::ENTRY.name(),
            organizations::Get::ENTRY.name(),
            projects::List::ENTRY.name(),
        ];
        entry.is_project_discovery_read()
            || (exposure.offers(FrontEnd::Mcp)
                && matches!(self, Self::Projects | Self::LinkedProjects)
                && directory_reads.contains(&entry.name()))
    }
}

impl ToolTable {
    /// The tools of `catalog`'s rows offered over MCP. O(rows × schema
    /// size), once.
    pub(crate) fn from_catalog<T>(
        catalog: &'static [CatalogEntry],
        tools_to_offer: &ToolSet<T>,
    ) -> Result<Self, Error> {
        let mut tools = Vec::new();
        let mut entries = Vec::new();
        let mut by_name = HashMap::default();
        for entry in catalog.iter().filter(|entry| match tools_to_offer {
            ToolSet::Management(_) => entry.exposure().offers(FrontEnd::Mcp),
            ToolSet::Discovery { scope, .. } => scope.offers(entry),
        }) {
            let tool = tool_of(entry)?;
            if by_name.insert(tool.name.to_string(), tools.len()).is_some() {
                return Err(Error::ToolNameClash {
                    name: tool.name.to_string(),
                });
            }
            tools.push(tool);
            entries.push(entry);
        }
        Ok(Self {
            tools: tools.into(),
            entries,
            by_name,
        })
    }

    /// Every tool, the same list for every caller.
    pub(crate) fn tools(&self) -> &[Tool] {
        &self.tools
    }

    /// The catalog row of the tool `name`; O(1) average.
    pub(crate) fn entry(&self, name: &str) -> Option<&'static CatalogEntry> {
        self.by_name.get(name).map(|&index| self.entries[index])
    }

    /// The tool `name`; O(1) average.
    pub(crate) fn tool(&self, name: &str) -> Option<&Tool> {
        self.by_name.get(name).map(|&index| &self.tools[index])
    }
}

fn tool_of(entry: &'static CatalogEntry) -> Result<Tool, Error> {
    let name = tool_name(entry.name());
    if !is_portable(&name) {
        return Err(Error::ToolNameNotPortable { name });
    }
    let input = schema::input_schema(entry)?;
    let description = match input.get("description") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        _ => {
            return Err(Error::Schema {
                command: entry.name(),
                problem: "input type has no doc comment to describe the tool",
            });
        }
    };
    let output = schema::output_schema(entry)?;
    Ok(
        Tool::new_with_raw(name, Some(description.into()), Arc::new(input))
            .with_raw_output_schema(Arc::new(output))
            .with_annotations(annotations(entry.effect())),
    )
}

/// The hints a client may show; never a guard (clients must treat them as
/// untrusted, MCP `server/tools`).
fn annotations(effect: Effect) -> ToolAnnotations {
    let hints = ToolAnnotations::new()
        .read_only(effect == Effect::Read)
        .idempotent(effect == Effect::Read)
        .open_world(false);
    match effect {
        Effect::Read => hints,
        Effect::Write => hints.destructive(false),
        Effect::Destructive => hints.destructive(true),
    }
}
