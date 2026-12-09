//! Project-bound API tokens: the authenticator over the token table
//! (`authenticator`), the identity a token proves (`identity`), the table
//! port (`source`) and the token itself (`robot_token`).
//! Uses the shared data-plane credential cache. Human review: auth.

mod authenticator;
mod identity;
mod invite_code;
mod robot_token;
mod roles;
mod source;

pub use authenticator::TokenAuthenticator;
pub use identity::TOKEN_USER_PREFIX;
pub(crate) use identity::{TOKEN_PROVIDER, robot_identity};
pub use invite_code::InviteCode;
pub use robot_token::RobotToken;
pub use source::TokenSource;
