//! The dev login flow: `/auth/login/liberty-dev/<secret>?origin=…`
//! redirects the browser to `<origin>#sid=<one-time sid>` (or the CLI
//! loopback callback with `?url=…` via [`LoginRedirect`](crate::LoginRedirect))
//! after checking the secret with [`DevLogin::admits`]; `/auth/fetch?sid=`
//! trades the sid for the dev token once, within
//! [`AuthLimits::sid_ttl`](liberty_core::AuthLimits::sid_ttl).
//!
//! **Security (human review):** sids are issued and redeemed through the shared
//! [`SidExchange`] (256-bit CSPRNG, SHA-256 digest keys, single-use, bounded).
//! Anyone who can reach the server can log in as the dev user, so the server
//! offers the flow only on a loopback bind serving `localhost` hosts
//! (`liberty-server` `config/bootstrap.rs`), and a login starts only with the
//! per-start [`LoginSecret`], which a caller forwarded by a proxy cannot know.
//! Pending sids live in memory: a restart forgets them (dev only).

use std::time::{Duration, Instant};

use liberty_core::AuthLimits;

use super::login_secret::{LoginSecret, LoginSecretDigest};
use super::token::DevToken;
use crate::sid_exchange::{DEFAULT_MAX_PENDING_SIDS, SessionId, SidExchange, SidExchangeError};

/// Dev login state: the token it hands out, the digest of the secret a
/// login must present, and the sids not yet traded (via [`SidExchange`]).
pub struct DevLogin {
    token: DevToken,
    secret: LoginSecretDigest,
    sids: SidExchange<()>,
}

impl DevLogin {
    /// The dev login handing out `token` to logins that present `secret`,
    /// using [`AuthLimits::DEFAULT.sid_ttl`].
    pub fn new(token: DevToken, secret: &LoginSecret) -> Self {
        Self::with_ttl(token, secret, AuthLimits::DEFAULT.sid_ttl)
    }

    /// The dev login handing out `token` with a custom sid `ttl`.
    pub fn with_ttl(token: DevToken, secret: &LoginSecret, ttl: Duration) -> Self {
        Self {
            token,
            secret: secret.digest(),
            sids: SidExchange::new(ttl, DEFAULT_MAX_PENDING_SIDS),
        }
    }

    /// Whether `presented` is the login secret (constant time).
    pub fn admits(&self, presented: &str) -> bool {
        self.secret.admits(presented)
    }

    /// Issues a sid valid until `now + ttl`.
    pub fn issue(&self, now: Instant) -> Result<SessionId, SidExchangeError> {
        self.sids.issue((), now)
    }

    /// Trades `sid` for the token, once.
    pub fn redeem(&self, sid: &str, now: Instant) -> Result<&DevToken, SidExchangeError> {
        self.sids.redeem(sid, now).map(|()| &self.token)
    }
}

/// Never prints the token or the pending sids.
impl std::fmt::Debug for DevLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevLogin").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "test-token-0123456789abcdefghijklmn";
    const SECRET: &str = "test-secret-0123456789abcdefghijk";

    fn login() -> DevLogin {
        let secret = LoginSecret::new(SECRET.into()).unwrap();
        DevLogin::new(DevToken::new(TOKEN.into()).unwrap(), &secret)
    }

    #[test]
    fn a_login_needs_the_secret() {
        let login = login();
        assert!(login.admits(SECRET));
        assert!(!login.admits(""));
        assert!(!login.admits(TOKEN));
    }

    #[test]
    fn dev_login_sid_is_single_use_and_expires() {
        let login = login();
        let now = Instant::now();
        let sid = login.issue(now).unwrap();
        assert_eq!(sid.as_str().len(), 64);
        assert_eq!(login.redeem(sid.as_str(), now).unwrap().expose(), TOKEN);
        assert_eq!(
            login.redeem(sid.as_str(), now),
            Err(SidExchangeError::SessionNotFound)
        );

        let late = login.issue(now).unwrap();
        assert_eq!(
            login.redeem(late.as_str(), now + AuthLimits::DEFAULT.sid_ttl),
            Err(SidExchangeError::SessionNotFound)
        );
        assert_eq!(
            login.redeem("not-a-sid", now),
            Err(SidExchangeError::SessionNotFound)
        );
    }

    #[test]
    fn sids_below_the_cap_stay_redeemable() {
        let login = login();
        let now = Instant::now();
        let sids: Vec<_> = (0..DEFAULT_MAX_PENDING_SIDS)
            .map(|i| login.issue(now + Duration::from_millis(i as u64)).unwrap())
            .collect();
        let late = now + Duration::from_millis(DEFAULT_MAX_PENDING_SIDS as u64);
        for sid in &sids {
            assert!(login.redeem(sid.as_str(), late).is_ok());
        }
    }

    #[test]
    fn sids_are_distinct_and_bounded() {
        let login = login();
        let now = Instant::now();
        let first = login.issue(now).unwrap();
        let rest: Vec<_> = (0..DEFAULT_MAX_PENDING_SIDS)
            .map(|i| {
                login
                    .issue(now + Duration::from_millis(1 + i as u64))
                    .unwrap()
            })
            .collect();
        assert!(rest.iter().all(|sid| sid != &first));
        assert_eq!(
            login.redeem(first.as_str(), now),
            Err(SidExchangeError::SessionNotFound)
        );
        assert!(
            login
                .redeem(rest[DEFAULT_MAX_PENDING_SIDS - 1].as_str(), now)
                .is_ok()
        );
    }

    #[test]
    fn debug_never_shows_secrets() {
        let login = login();
        let sid = login.issue(Instant::now()).unwrap();
        assert_eq!(format!("{login:?}"), "DevLogin { .. }");
        assert_eq!(format!("{sid:?}"), "SessionId(<redacted>)");
    }
}
