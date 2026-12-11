//! One catalog row: everything a front end needs to expose a command
//! without knowing it. Rows are built only by `commands!` (`table.rs`).

use std::any::TypeId;
use std::fmt;

use liberty_core::ApiVersion;
use schemars::{Schema, SchemaGenerator};
use serde::{Serialize, Serializer};

use crate::catalog::command::NotImplemented;
use crate::catalog::family::ApiFamily;
use crate::catalog::requirement::Requirement;
use crate::service::Runner;

/// The name of a command, `<area>.<verb>` (`cors.add`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandName(&'static str);

impl CommandName {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self(name)
    }

    /// The name as text.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for CommandName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Serialize for CommandName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

/// What running a command does to stored state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    /// Reads only.
    Read,
    /// Creates or changes something; supports a dry run.
    Write,
    /// Deletes or revokes; the CLI, MCP and console need `confirm: <target id>`.
    Destructive,
}

/// The tenant level a command's target is at (`Target`'s variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetLevel {
    /// The instance.
    Instance,
    /// One organization.
    Organization,
    /// One project.
    Project,
    /// One dataset of a project.
    Dataset,
}

/// A front end generated from the catalog (Sanity's HTTP API is not one:
/// its routes are files, named by [`CatalogEntry::family`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrontEnd {
    /// Project MCP with explicit content access.
    ProjectContent,
    /// Discovery of a linked user's own content projects before selection.
    LinkedDiscovery,
    /// The in-process `liberty` CLI.
    Cli,
    /// The MCP server.
    Mcp,
    /// The embedded management console.
    Console,
}

impl FrontEnd {
    const fn bit(self) -> u8 {
        match self {
            Self::Cli => 1,
            Self::Mcp => 2,
            Self::Console => 4,
            Self::ProjectContent => 8,
            Self::LinkedDiscovery => 16,
        }
    }
}

/// Which generated front ends offer a command, and the Sanity CLI command
/// that sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Exposure {
    front_ends: u8,
    sanity_cli: Option<&'static str>,
}

impl Exposure {
    pub(crate) const fn on(front_ends: &[FrontEnd], sanity_cli: Option<&'static str>) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < front_ends.len() {
            bits |= front_ends[i].bit();
            i += 1;
        }
        Self {
            front_ends: bits,
            sanity_cli,
        }
    }

    /// Explicit opt-in. Merely implementing a command never publishes it.
    pub(crate) const fn with_console(mut self) -> Self {
        self.front_ends |= FrontEnd::Console.bit();
        self
    }

    /// Whether `front_end` offers the command.
    pub const fn offers(self, front_end: FrontEnd) -> bool {
        self.front_ends & front_end.bit() != 0
    }

    /// The Sanity CLI command that sends it (`cors add`), if any.
    pub const fn sanity_cli(self) -> Option<&'static str> {
        self.sanity_cli
    }
}

/// Whether Sanity's HTTP API serves a command: its family, and the API
/// version the Sanity CLI sends when it differs from the family's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Route {
    /// A route of Sanity's management API.
    Sanity {
        family: ApiFamily,
        version: Option<ApiVersion>,
    },
    /// Liberty's own: the `liberty` CLI, MCP, or Liberty's own pages.
    LibertyOnly,
}

/// One command of the catalog.
#[derive(Debug, Clone, Copy)]
pub struct CatalogEntry {
    pub(crate) name: CommandName,
    pub(crate) effect: Effect,
    pub(crate) requires: Requirement,
    pub(crate) target_level: TargetLevel,
    pub(crate) route: Route,
    pub(crate) exposure: Exposure,
    pub(crate) input_schema: fn() -> Schema,
    pub(crate) output_schema: fn() -> Schema,
    pub(crate) subschemas: fn(&mut SchemaGenerator, &mut SchemaGenerator) -> (Schema, Schema),
    pub(crate) output_type: fn() -> TypeId,
    pub(crate) runner: Runner,
}

impl CatalogEntry {
    /// `<area>.<verb>`.
    pub const fn name(&self) -> CommandName {
        self.name
    }

    /// What it does to stored state.
    pub const fn effect(&self) -> Effect {
        self.effect
    }

    /// What authorizes it.
    pub const fn requires(&self) -> Requirement {
        self.requires
    }

    /// The tenant level of its target.
    pub const fn target_level(&self) -> TargetLevel {
        self.target_level
    }

    /// The family of Sanity's HTTP API that serves it; `None` for commands
    /// Sanity has no route for (keys, the audit log, bootstrap).
    pub const fn family(&self) -> Option<ApiFamily> {
        match self.route {
            Route::Sanity { family, .. } => Some(family),
            Route::LibertyOnly => None,
        }
    }

    /// The API version the Sanity CLI sends for it: the row's own, else its
    /// family's.
    pub const fn api_version(&self) -> Option<ApiVersion> {
        match self.route {
            Route::Sanity {
                version: Some(version),
                ..
            } => Some(version),
            Route::Sanity {
                family,
                version: None,
            } => Some(family.cli_api_version()),
            Route::LibertyOnly => None,
        }
    }

    /// Which front ends offer it.
    pub const fn exposure(&self) -> Exposure {
        self.exposure
    }

    /// The JSON Schema of its input.
    pub fn input_schema(&self) -> Schema {
        (self.input_schema)()
    }

    /// The JSON Schema of its output.
    pub fn output_schema(&self) -> Schema {
        (self.output_schema)()
    }

    /// Register the input and result with the caller's deserialization and
    /// serialization generators. Use this for a multi-command document where
    /// the caller collects definitions, including the root types.
    pub fn subschemas(
        &self,
        inputs: &mut SchemaGenerator,
        outputs: &mut SchemaGenerator,
    ) -> (Schema, Schema) {
        (self.subschemas)(inputs, outputs)
    }

    /// Whether its task has landed (its output is not [`NotImplemented`]).
    pub fn is_implemented(&self) -> bool {
        (self.output_type)() != TypeId::of::<NotImplemented>()
    }

    /// An explicitly selected, implemented read the console offers.
    pub fn is_console_read(&self) -> bool {
        self.offered_to_console() && self.effect() == Effect::Read
    }

    /// An explicitly selected, implemented write or destructive command the
    /// console offers (dry run and confirmation: `service/confirm.rs`).
    pub fn is_console_write(&self) -> bool {
        self.offered_to_console() && self.effect() != Effect::Read
    }

    /// Whether this command is one of the selected-project discovery reads
    /// (`project.get`, `dataset.list`, `schema.list`, `schema.get`) allowed
    /// alongside [`FrontEnd::ProjectContent`] on a content-bound MCP service.
    pub fn is_project_discovery_read(&self) -> bool {
        use crate::Command as _;
        use crate::command::{datasets, projects, schemas};
        self.exposure().offers(FrontEnd::Mcp)
            && self.effect() == Effect::Read
            && self.is_implemented()
            && [
                projects::Get::ENTRY.name(),
                datasets::List::ENTRY.name(),
                schemas::List::ENTRY.name(),
                schemas::Get::ENTRY.name(),
            ]
            .contains(&self.name())
    }

    fn offered_to_console(&self) -> bool {
        self.exposure().offers(FrontEnd::Console) && self.is_implemented()
    }

    /// Whether HTTP serves it: a route of Sanity's API, or Liberty's own
    /// page for a command no generated front end offers (`invite.accept`).
    /// Commands only the `liberty` CLI or MCP offer are never served over
    /// HTTP.
    pub const fn served_over_http(&self) -> bool {
        match self.route {
            Route::Sanity { .. } => true,
            Route::LibertyOnly => self.exposure.front_ends == 0,
        }
    }

    /// How `Service::run_named` runs it.
    pub(crate) const fn runner(&self) -> Runner {
        self.runner
    }
}
