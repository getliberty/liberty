//! [`parse_stored_role`]: a stored membership or robot role name read as
//! its [`Role`] tier, validated [`RoleName`] and precedence ([`ParsedRole`]);
//! the one parser of stored role names. Human review: auth.

use liberty_store::StoreError;

use super::{BuiltinRole, Role};
use crate::grants::RoleName;

/// A parsed stored role name: its coarse [`Role`] tier, validated [`RoleName`],
/// and precedence rank (`administrator(5) > developer(4) > editor(3) >
/// contributor(2) > viewer(1) > custom(0)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedRole {
    pub(crate) role: Role,
    pub(crate) name: RoleName,
    pub(crate) precedence: u8,
}

impl ParsedRole {
    pub(crate) fn robot_tier(&self) -> Role {
        Role::robot_ceiling(self.name.as_str()).unwrap_or(self.role)
    }
}

/// Parses a stored membership or robot role name into its [`ParsedRole`].
/// Recognizes the 5 built-in roles ([`BuiltinRole`]) and validates custom role names via
/// [`RoleName::new`], returning [`StoreError::InvalidStoredValue`] only for
/// syntactically invalid stored names.
pub(crate) fn parse_stored_role(column: &'static str, raw: &str) -> Result<ParsedRole, StoreError> {
    if let Some(builtin) = BuiltinRole::named(raw) {
        return Ok(ParsedRole {
            role: builtin.tier(),
            name: builtin.role_name(),
            precedence: builtin.precedence(),
        });
    }
    let name = RoleName::new(raw).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: raw.to_owned(),
        reason: error.to_string(),
    })?;
    Ok(ParsedRole {
        role: Role::Viewer,
        name,
        precedence: 0,
    })
}
