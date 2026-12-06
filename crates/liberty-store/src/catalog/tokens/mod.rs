//! Robot-backed API tokens (`public.robots` + `public.robot_memberships`,
//! migration `0024_access.sql`). Human review: auth.

mod model;
mod queries;

pub use model::StoredToken;
pub use queries::Tokens;
