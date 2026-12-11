//! Test doubles: a seeded store and the membership port (`lake`),
//! commands (`commands`) and call contexts (`context`); accounts and
//! refusals (`users`); a command's applied output (`outcome`); a lock a
//! test holds while a call waits on it (`locks`).

mod commands;
mod context;
mod lake;
mod locks;
mod outcome;
mod users;

pub(crate) use commands::{FAKE_ORIGIN, FakeDelete, FakeWrite, SECRET, UnboundDelete};
pub(crate) use context::{
    CORS_CREATE, MCP, console, http, http_from, mcp, operator, organization_admin, project_member,
};
pub(crate) use lake::{Lake, OPTIONS, robot};
pub(crate) use locks::after_commit;
pub(crate) use outcome::applied;
pub(crate) use users::{add_user, disable_user, refused};
