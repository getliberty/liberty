//! [`McpLimits`]: the budgets of one MCP tool call (`liberty-mcp`): how
//! long a person has to confirm a destructive call, how large a request
//! and a result may be. Its defaults: [`McpLimits::DEFAULT`].

use std::time::Duration;

use super::GraphqlLimits;

/// Budgets of one MCP tool call. Liberty's own: Sanity has no MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct McpLimits {
    /// How long a person has to answer the confirmation of a destructive
    /// tool call; past it nothing runs.
    pub confirm_ttl: Duration,
    /// Largest tool result, in bytes of its JSON. A larger result is a tool
    /// error that asks for a narrower call, never a truncated answer.
    pub max_result_bytes: usize,
    /// Largest MCP request body over HTTP; a larger one is refused with
    /// 413 before it is parsed. At least the largest tool input plus
    /// [`ENVELOPE_BYTES`](Self::ENVELOPE_BYTES)
    /// ([`Limits::check_mcp_request`](super::Limits::check_mcp_request)).
    pub max_request_bytes: usize,
}

impl McpLimits {
    /// Room for the JSON-RPC envelope and the other arguments around the
    /// largest tool input.
    pub const ENVELOPE_BYTES: usize = 64 * 1024;

    /// The defaults (`Limits::DEFAULT.mcp`): 120 s to confirm, 256 KiB per
    /// result, and a request as large as the largest tool input (a GraphQL
    /// deploy specification, `GraphqlLimits::max_spec_bytes`) plus 64 KiB.
    pub const DEFAULT: Self = Self {
        confirm_ttl: Duration::from_secs(120),
        max_result_bytes: 256 * 1024,
        max_request_bytes: GraphqlLimits::DEFAULT.max_spec_bytes + Self::ENVELOPE_BYTES,
    };
}
