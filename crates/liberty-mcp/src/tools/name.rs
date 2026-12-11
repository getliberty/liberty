//! A tool's name from its command's: `.` becomes `_` (`cors.add` →
//! `cors_add`), because several model APIs accept only
//! `[A-Za-z0-9_-]{1,64}`. The table checks the mapping is injective; there
//! is no reverse mapping, the table's index is the way back.

use liberty_manage::CommandName;

/// The MCP tool name of `command`.
pub(crate) fn tool_name(command: CommandName) -> String {
    command.as_str().replace('.', "_")
}

/// Whether `name` is portable across model APIs: `[A-Za-z0-9_-]{1,64}`.
pub(crate) fn is_portable(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}
