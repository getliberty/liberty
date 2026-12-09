//! Project roles: the five built-in roles and their names (`builtin`:
//! [`BuiltinRole`]), a caller's permission tier ([`Role`], `tier`: what it
//! may do to documents and to the project) and the one parser of stored
//! role names (`stored`). Human review: auth.

mod builtin;
mod stored;
mod tier;

pub use builtin::{BuiltinRole, NotBuiltinRole};
pub(crate) use stored::parse_stored_role;
pub use tier::{ProjectPermission, Role, UnknownRole};
