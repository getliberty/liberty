//! Grant model, built-in role translation table, GROQ grant compiler,
//! `$identity` binding, `/acl` rows, and `ReadGrant` pushdown agreement. Human review: grants.

mod builtin;
mod compile;
mod fixture;
mod safety;
mod write_grants;
