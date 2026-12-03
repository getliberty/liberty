//! [`AuthLimits`]: operational bounds for token caching, password hashing,
//! sessions, failed-auth throttling and per-user/per-project access totals
//! (M2 W7, M5 plan F0b/A1/A2, SEC-8, SEC-14).

use std::time::Duration;

/// Bounds of authentication, sessions, password verification and throttling.
/// Liberty's own: Sanity publishes no revocation delay, hashing cost or
/// throttling quotas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthLimits {
    /// How long one token lookup (found or not) is reused before the token
    /// table is asked again: the longest a deleted (revoked) token keeps
    /// working on a node, and the longest a refused token stays refused.
    pub token_cache_ttl: Duration,
    /// Found tokens one node keeps. When full, expired entries are dropped
    /// first (oldest first, O(1) amortized); a lookup that still finds no
    /// room is answered uncached.
    pub token_cache_entries: usize,
    /// Refused digests (no such token) one node keeps, apart from the found
    /// tokens so random tokens can neither grow memory nor push a valid
    /// token out.
    pub token_cache_misses: usize,
    /// Token-table lookups one node runs at once. They run before any
    /// endpoint's store slot, so they get their own small bound; a lookup
    /// that finds it full is answered 503 at once (never allowed, never
    /// 401).
    pub token_lookups: usize,
    /// Maximum callers waiting for existing data-plane lookups per
    /// authenticator. Each waits at most once and takes no database slot.
    pub credential_waiters: usize,
    /// How often each node reads the access generation of the projects it
    /// cached credentials for (`projects.access_generation`, one statement
    /// for all of them): a role change or removal reaches every request and
    /// open listener on the node at most this long, plus that statement,
    /// after it commits (decision 2026-12-17-membership-revocation).
    pub access_revalidate: Duration,
    /// How long one revalidation pass may take before it counts as failed.
    /// Cached credentials are served only while a pass succeeded within the
    /// last two periods plus this budget: a node whose passes stop (a hung
    /// statement, a dead worker) reads every credential again instead of
    /// serving a role it can no longer check (decision
    /// 2026-12-18-revocation-gaps).
    pub access_pass_budget: Duration,
    /// Projects whose access generation one node follows. A project past
    /// the bound is not followed: its credentials are read again on every
    /// request (never served stale).
    pub access_projects: usize,
    /// How often the tokens used since the last write get one
    /// `last_used_at` update (one statement for all of them).
    pub last_used_flush: Duration,
    /// Argon2id memory cost in KiB (OWASP minimum: 19 MiB = 19,456 KiB).
    pub argon2_m_kib: u32,
    /// Argon2id time cost (iterations; OWASP minimum at 19 MiB: 2).
    pub argon2_t: u32,
    /// Argon2id degree of parallelism (lanes; OWASP minimum: 1).
    pub argon2_p: u32,
    /// Concurrent password verifications allowed on the blocking pool.
    pub verify_permits: usize,
    /// Lifetime of a newly issued Bearer session token (M5 plan Q6: 30 days).
    pub session_ttl: Duration,
    /// Lifetime of a single-use login `sid` (one home; `DevLogin` moves here
    /// in M5-A2).
    pub sid_ttl: Duration,
    /// Maximum bytes read from one public key set or client secret file.
    pub identity_file_bytes: u64,
    /// Time to finish the browser round trip with the identity provider.
    pub oidc_attempt_ttl: Duration,
    /// Maximum concurrent outbound code exchanges per provider.
    pub oidc_exchanges: usize,
    /// Deadline to receive a token response, including the body.
    pub oidc_timeout: Duration,
    /// Maximum response size accepted from the token endpoint, in bytes.
    pub oidc_response_bytes: usize,
    /// Failed authentication attempts permitted per client address per minute
    /// before returning 429 with `Retry-After` (SEC-8).
    pub failed_auth_per_minute_per_address: u32,
    /// Failed password login attempts permitted per account per hour before
    /// returning 429 with `Retry-After` (SEC-8).
    pub failed_login_per_hour_per_account: u32,
    /// Maximum stored key-value / preference keys per user (SEC-14).
    pub max_keys_per_user: usize,
    /// Maximum live datasets per project (SEC-14).
    pub max_datasets_per_project: usize,
}

impl AuthLimits {
    /// OWASP Argon2id minimum memory cost in KiB (19 MiB).
    pub const MIN_ARGON2_M_KIB: u32 = 19_456;
    /// OWASP Argon2id minimum time cost (iterations at 19 MiB).
    pub const MIN_ARGON2_T: u32 = 2;
    /// OWASP Argon2id minimum degree of parallelism (lanes).
    pub const MIN_ARGON2_P: u32 = 1;

    /// The defaults (`Limits::DEFAULT.auth`): 5 s token-cache TTL, 10,000
    /// cached tokens and 10,000 refused digests, 8 concurrent lookups,
    /// access generations read every 500 ms (a pass may take 1 s) for up to
    /// 20,000 projects, 1 min `last_used_at` flush, OWASP Argon2id minimum (19,456 KiB,
    /// t = 2, p = 1), 4 verify permits, 30-day sessions, 60 s login sids,
    /// 30 failed auths/min/address, 20 failed logins/hour/account, 1,000 keys
    /// per user, and 100 datasets per project.
    pub const DEFAULT: Self = Self {
        token_cache_ttl: Duration::from_secs(5),
        token_cache_entries: 10_000,
        token_cache_misses: 10_000,
        token_lookups: 8,
        credential_waiters: 32,
        access_revalidate: Duration::from_millis(500),
        access_pass_budget: Duration::from_secs(1),
        access_projects: 20_000,
        last_used_flush: Duration::from_mins(1),
        argon2_m_kib: Self::MIN_ARGON2_M_KIB,
        argon2_t: Self::MIN_ARGON2_T,
        argon2_p: Self::MIN_ARGON2_P,
        verify_permits: 4,
        session_ttl: Duration::from_hours(24 * 30),
        sid_ttl: Duration::from_secs(60),
        identity_file_bytes: 1024 * 1024,
        oidc_attempt_ttl: Duration::from_mins(5),
        oidc_exchanges: 8,
        oidc_timeout: Duration::from_secs(10),
        oidc_response_bytes: 64 * 1024,
        failed_auth_per_minute_per_address: 30,
        failed_login_per_hour_per_account: 20,
        max_keys_per_user: 1_000,
        max_datasets_per_project: 100,
    };
}
