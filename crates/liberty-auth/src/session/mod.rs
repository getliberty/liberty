//! Bearer session tokens, session store port, session authenticator and
//! failed-authentication throttling (M5 Tasks F0b, A1 and A2).
//! Human review: auth.

mod authenticator;
mod bounded_store;
mod source;
mod throttle;
mod token;

pub use authenticator::{SESSION_PROVIDER, SessionAuthenticator};
pub use source::SessionSource;
pub use throttle::{ClientKey, FailureThrottle, ThrottleError, Throttled};
pub use token::{IssuedSession, SessionToken};
