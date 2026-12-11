//! The catalog rows offered over MCP as MCP tools ([`ToolTable`]), built
//! once at startup. The table is the only place a tool is built and the only
//! index a call is dispatched through, so a row not offered over MCP (the
//! CLI-only ones) has no tool and no way in.

mod name;
mod schema;
mod table;

pub(crate) use schema::DRY_RUN;
pub(crate) use table::ToolTable;
