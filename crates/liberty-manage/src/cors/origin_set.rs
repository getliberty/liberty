//! A project's allowed origins, compiled once for the per-request CORS
//! decision: exact origins in a hash map, wildcard origins in a short list.

use foldhash::HashMap;
use http::HeaderValue;

use super::origin::{CorsOrigin, OriginError, OriginKind};
use super::pattern::{OriginPattern, RequestOrigin};

/// The `Origin` header value browsers send for a page opened from a local
/// file where they do not send `null`; what `file:///*` allows.
const LOCAL_FILE_ORIGIN: &str = "file://";

/// One allowed origin of a project and whether it may send credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsRule {
    origin: CorsOrigin,
    allow_credentials: bool,
}

impl CorsRule {
    /// Refuses `*` with credentials: every website could then act with the
    /// token or session of any logged-in visitor (MGMT-R §2.5, §3.3).
    pub fn new(origin: CorsOrigin, allow_credentials: bool) -> Result<Self, OriginError> {
        if allow_credentials && matches!(origin.kind(), OriginKind::Blanket) {
            return Err(OriginError::BlanketWildcardWithCredentials);
        }
        Ok(Self {
            origin,
            allow_credentials,
        })
    }

    /// The origin.
    pub fn origin(&self) -> &CorsOrigin {
        &self.origin
    }

    /// Whether a matching origin may send credentials.
    pub fn allow_credentials(&self) -> bool {
        self.allow_credentials
    }
}

/// What CORS answers a request's `Origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorsDecision {
    /// No rule matches: no CORS header is sent.
    Deny,
    /// A rule matches; `credentials` when any matching rule allows them.
    Allow {
        /// Whether `Access-Control-Allow-Credentials: true` is sent.
        credentials: bool,
    },
}

/// A project's rules, compiled once (when its origins change) and asked on
/// every request.
#[derive(Debug, Clone, Default)]
pub struct OriginSet {
    /// Exact origins (`null` and `file://` included) and their credentials.
    exact: HashMap<Box<str>, bool>,
    /// Wildcard origins, those allowing credentials first.
    patterns: Vec<(OriginPattern, bool)>,
    /// `*` is listed (never with credentials).
    blanket: bool,
}

impl OriginSet {
    /// Compiles `rules`. `O(r log r)` for `r` rules.
    pub fn new(rules: impl IntoIterator<Item = CorsRule>) -> Self {
        let mut set = Self::default();
        for CorsRule {
            origin,
            allow_credentials,
        } in rules
        {
            let key = match origin.kind() {
                OriginKind::Blanket => {
                    set.blanket = true;
                    continue;
                }
                OriginKind::Pattern(pattern) => {
                    set.patterns.push((pattern.clone(), allow_credentials));
                    continue;
                }
                OriginKind::LocalFiles => LOCAL_FILE_ORIGIN,
                OriginKind::Exact => origin.as_str(),
            };
            *set.exact.entry(key.into()).or_default() |= allow_credentials;
        }
        set.patterns
            .sort_by_key(|(_, allow_credentials)| !allow_credentials);
        set
    }

    /// The decision for a request's `Origin`: allowed when any rule matches,
    /// with credentials when any matching rule allows them. An `Origin` that
    /// is not visible ASCII is no origin a rule can name: [`CorsDecision::Deny`].
    ///
    /// `O(|origin|)` for the exact lookup, plus `O(w·|origin|)` for `w`
    /// wildcard rules, read only until one allowing credentials matches.
    pub fn decide(&self, origin: &HeaderValue) -> CorsDecision {
        let Ok(text) = origin.to_str() else {
            return CorsDecision::Deny;
        };
        let mut allowed = self.blanket;
        match self.exact.get(text) {
            Some(true) => return CorsDecision::Allow { credentials: true },
            Some(false) => allowed = true,
            None => {}
        }
        if !self.patterns.is_empty()
            && let Some(request) = RequestOrigin::parse(text)
            && let Some((_, credentials)) = self
                .patterns
                .iter()
                .find(|(pattern, _)| pattern.matches(&request))
        {
            return CorsDecision::Allow {
                credentials: *credentials,
            };
        }
        if allowed {
            CorsDecision::Allow { credentials: false }
        } else {
            CorsDecision::Deny
        }
    }
}
