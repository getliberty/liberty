//! Integration tests of `liberty-auth`: project tokens over an in-memory
//! token table and over the store's real one, the bound on lookups, and
//! role permissions.

mod any_of;
mod grants;
mod lookup_bound;
mod password;
mod permissions;
mod robots;
mod sessions;
mod table;
mod throttle;
mod tokens;
