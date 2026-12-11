//! The credential an MCP client presents ([`BearerToken`]), the port that
//! turns it into a principal ([`Authenticator`]), and why it may not
//! ([`AuthFailure`]: refused, or not checkable right now).

use std::fmt;

use liberty_manage::ResolvedCaller;
use zeroize::Zeroizing;

/// The stdio credential environment variable.
pub const TOKEN_ENV: &str = "LIBERTY_TOKEN";

/// A bearer token as presented: a robot or session token. Wiped on drop;
/// its `Debug` never shows it.
#[derive(Clone)]
pub struct BearerToken(Zeroizing<String>);

impl BearerToken {
    /// The token `text`, or `None` when it is empty.
    pub fn new(text: String) -> Option<Self> {
        (!text.trim().is_empty()).then(|| Self(Zeroizing::new(text)))
    }

    /// The token's text, for the resolver.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BearerToken([redacted])")
    }
}

/// Credential refusals are distinct from saturation and store failures.
#[derive(Debug, thiserror::Error)]
pub enum AuthFailure {
    /// Unknown, revoked or expired. Deliberately without a reason, so an
    /// answer is no oracle on which.
    #[error("the token was refused")]
    Refused,
    /// A resource-bound access token needs an additional grant.
    #[error("insufficient scope")]
    InsufficientScope,
    /// Too many credential lookups at once; retry shortly.
    #[error("too many credential lookups at once; retry shortly")]
    Busy,
    /// The credential store could not be read. The cause is logged by the
    /// transport and never sent to the client.
    #[error("the credential store could not be read: {0}")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Resolve the token and its current memberships once per request.
pub trait Authenticator: Send + Sync + 'static {
    /// The principal `token` proves, or why it proves none.
    fn authenticate(
        &self,
        token: &BearerToken,
    ) -> impl Future<Output = Result<ResolvedCaller, AuthFailure>> + Send;
}
