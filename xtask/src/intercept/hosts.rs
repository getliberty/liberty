//! The hosts the interception harness intercepts: the single source for certificate names,
//! the proxy's SNI check, the Node DNS shim and Chromium resolver rules.

use liberty_wire::hosts::{HostName, LOCAL_API_SUFFIX, Within};

/// Domains whose hosts the interception harness redirects to Liberty. Each covers the domain
/// itself and its project subdomains (`<projectId>.<suffix>`). Defined once in
/// `liberty-wire`, which `xtask serve` also passes to the server.
pub const INTERCEPT_SUFFIXES: &[&str] = liberty_wire::hosts::SANITY_API_SUFFIXES;

/// The API host suffixes a Liberty behind the interception harness
/// answers for: the local one ([`LOCAL_API_SUFFIX`]), then
/// [`INTERCEPT_SUFFIXES`].
pub(crate) fn served_suffixes() -> Vec<&'static str> {
    std::iter::once(LOCAL_API_SUFFIX)
        .chain(INTERCEPT_SUFFIXES.iter().copied())
        .collect()
}

/// Sanity's asset CDN hosts redirected to Liberty (exact hosts only, never
/// subdomains). Defined once in `liberty-wire`.
pub const INTERCEPT_CDN_HOSTS: &[&str] = liberty_wire::hosts::SANITY_CDN_SUFFIXES;

/// Domains Sanity owns. Every host in them (at any depth) is routed to the
/// TLS-terminating reverse proxy, so a suite process can never reach the real
/// service: hosts Liberty serves ([`INTERCEPT_SUFFIXES`] and
/// [`INTERCEPT_CDN_HOSTS`]) are forwarded, all others are refused there
/// (Chromium) or refused by the DNS shim (Node), and recorded. Observed in Studio e2e runs: `<project>.api.sanity.work`,
/// `core.sanity-cdn.com` (bridge.js), `design-system-static.sanity.io`
/// (fonts); listed in the Studio inventory: `cdn.sanity.io`, `sentry.sanity.io`,
/// `www.sanity.io`, `public.sanity.io`, `sanity-cdn.com` modules.
pub const SANITY_OWNED_SUFFIXES: &[&str] = &[
    "sanity.io",
    "sanity.work",
    "sanity.dev",
    "sanity.build",
    "sanity-cdn.com",
    "sanity-cdn.work",
];

/// The Presentation tool's preview iframe origin, served locally by the
/// intercept proxy from the vendored `vendor/sanity/dev/preview-iframe/dist/`
/// build during Studio e2e runs. Kept separate from [`INTERCEPT_SUFFIXES`],
/// which names Liberty's own API host suffixes (`LIBERTY_API_SUFFIXES`).
/// Browser-only: Chromium maps `*.sanity.dev` to the proxy via
/// `--host-resolver-rules`, so Node's `dns-shim.mjs` intentionally does not
/// intercept it.
pub const PREVIEW_HOST: &str = "test-studio-preview-iframe.sanity.dev";

/// How the harness handles a known Sanity-owned host. No
/// Sanity-owned host is ever reached directly. One with no policy is refused
/// and fails the stage, so a Studio release that fetches something new is
/// noticed at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPolicy {
    /// Liberty serves it: the proxy forwards it ([`InterceptedHost`],
    /// from [`INTERCEPT_SUFFIXES`] and [`INTERCEPT_CDN_HOSTS`]).
    Serve,
    /// Served locally by the intercept proxy from the vendored preview iframe
    /// build ([`PREVIEW_HOST`]).
    ServePreview,
    /// Sanity's frontend files or apps, which Liberty never serves or
    /// vendors: refused, and the Studio works without them, so the refusal
    /// is expected and does not fail the stage.
    RefusedInert {
        /// What the host carries and why the Studio works without it.
        reason: &'static str,
    },
}

/// A Sanity-owned host refused by design: [`HostPolicy::RefusedInert`].
struct InertHost {
    /// The exact host name; its subdomains are not covered.
    name: &'static str,
    reason: &'static str,
}

/// The refused-inert hosts: the one table of them.
const INERT_HOSTS: &[InertHost] = &[
    InertHost {
        name: "core.sanity-cdn.com",
        reason: "bridge.js, the dashboard bridge: the Studio runs without a dashboard",
    },
    InertHost {
        name: "design-system-static.sanity.io",
        reason: "web fonts: the browser falls back to its own",
    },
    InertHost {
        name: "sanity-cdn.com",
        reason: "auto-updating Studio modules: the Studio keeps the version it was built with",
    },
    InertHost {
        name: "studio-static.sanity.io",
        reason: "Inter web fonts of the built Studio's default document (font-display: swap): \
                 the browser falls back to its own",
    },
    InertHost {
        name: "ppsg7ml5.apicdn.sanity.io",
        reason: "the preview iframe's own client reads the hosted Sanity project ppsg7ml5; \
                 Liberty never contacts Sanity, and the presentation cases assert only the \
                 iframe's attachment and viewport",
    },
];

/// Whether `name` (case-insensitive, optional trailing dot or `:port`) is the
/// Presentation preview iframe host ([`PREVIEW_HOST`]).
pub fn is_preview_host(name: &str) -> bool {
    matches!(
        HostName::parse(name).within(PREVIEW_HOST),
        Some(Within::Itself)
    )
}

impl HostPolicy {
    /// Whether the intercept proxy serves this host (forwarded to Liberty or
    /// served locally from the vendored preview iframe build).
    pub const fn is_served(self) -> bool {
        matches!(self, Self::Serve | Self::ServePreview)
    }

    /// The policy of `name` (case-insensitive, optional trailing dot), or
    /// `None` when the harness does not know the host.
    pub fn of(name: &str) -> Option<Self> {
        if InterceptedHost::covering(name).is_some() {
            return Some(Self::Serve);
        }
        if is_preview_host(name) {
            return Some(Self::ServePreview);
        }
        let host = HostName::parse(name);
        INERT_HOSTS
            .iter()
            .find(|known| matches!(host.within(known.name), Some(Within::Itself)))
            .map(|known| Self::RefusedInert {
                reason: known.reason,
            })
    }
}

/// Whether `name` (case-insensitive, optional trailing dot) is `suffix` or
/// any host below it ([`HostName`], the matcher the server uses too).
pub fn within(name: &str, suffix: &str) -> bool {
    HostName::parse(name).within(suffix).is_some()
}

/// Whether a suite process must not reach `name` itself: a Sanity-owned host
/// Liberty does not serve, refused-inert ones included.
pub fn refused(name: &str) -> bool {
    SANITY_OWNED_SUFFIXES
        .iter()
        .any(|suffix| within(name, suffix))
        && !HostPolicy::of(name).is_some_and(HostPolicy::is_served)
}

/// Whether an intercepted entry matches subdomains or only the exact host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostMatch {
    /// The host itself and one label below it (`*.<suffix>` and `<suffix>`).
    Suffix,
    /// Only the exact host (`<host>`), never a subdomain.
    Exact,
}

/// One intercepted domain or exact CDN host redirected to Liberty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterceptedHost {
    suffix: &'static str,
    kind: HostMatch,
}

impl InterceptedHost {
    /// Every intercepted domain and CDN host: [`INTERCEPT_SUFFIXES`] first,
    /// then [`INTERCEPT_CDN_HOSTS`].
    pub fn all() -> impl Iterator<Item = Self> {
        INTERCEPT_SUFFIXES
            .iter()
            .map(|&suffix| Self {
                suffix,
                kind: HostMatch::Suffix,
            })
            .chain(INTERCEPT_CDN_HOSTS.iter().map(|&suffix| Self {
                suffix,
                kind: HostMatch::Exact,
            }))
    }

    /// The intercepted domain or CDN host that covers `name`, if any.
    pub fn covering(name: &str) -> Option<Self> {
        Self::all().find(|host| host.covers(name))
    }

    pub fn suffix(self) -> &'static str {
        self.suffix
    }

    /// The DNS name patterns of this entry: wildcard first (`*.<suffix>`,
    /// `<suffix>`) for API suffixes, and only `<host>` for exact CDN hosts.
    /// These are the leaf certificate's names.
    pub fn dns_patterns(self) -> Vec<String> {
        match self.kind {
            HostMatch::Suffix => vec![format!("*.{}", self.suffix), self.suffix.to_owned()],
            HostMatch::Exact => vec![self.suffix.to_owned()],
        }
    }

    /// Whether `name` (case-insensitive, optional trailing dot) is covered by
    /// this entry: precisely what the certificate patterns cover.
    pub fn covers(self, name: &str) -> bool {
        match (self.kind, HostName::parse(name).within(self.suffix)) {
            (_, Some(Within::Itself)) => true,
            (HostMatch::Suffix, Some(Within::Below(label))) => {
                !label.is_empty() && !label.contains('.')
            }
            (HostMatch::Exact, Some(Within::Below(_))) | (_, None) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HostPolicy, InterceptedHost};

    #[test]
    fn covers_the_domain_and_one_label_below() {
        for name in [
            "api.sanity.work",
            "e2eproj1.api.sanity.work",
            "E2EPROJ1.API.SANITY.WORK.",
            "api.sanity.io",
            "abc.api.sanity.io",
        ] {
            assert!(InterceptedHost::covering(name).is_some(), "{name}");
        }
    }

    #[test]
    fn rejects_other_and_deeper_names() {
        for name in [
            "example.org",
            "sanity.work",
            "xapi.sanity.work",
            ".api.sanity.work",
            "a.b.api.sanity.work",
            "api.sanity.work.evil.org",
            "",
        ] {
            assert!(InterceptedHost::covering(name).is_none(), "{name}");
        }
    }

    #[test]
    fn non_served_sanity_hosts_are_refused() {
        for name in [
            "design-system-static.sanity.io",
            "core.sanity-cdn.com",
            "sentry.sanity.io",
            "www.sanity.io",
            "sanity.dev",
            "x.y.sanity.build",
            "a.b.api.sanity.work",
        ] {
            assert!(super::refused(name), "{name}");
        }
        for name in [
            "e2eproj1.api.sanity.work",
            "api.sanity.io",
            "example.org",
            "notsanity.io",
        ] {
            assert!(!super::refused(name), "{name}");
        }
    }

    #[test]
    fn static_hosts_are_refused_inert_and_unknown_ones_have_no_policy() {
        for name in [
            "core.sanity-cdn.com",
            "Design-System-Static.Sanity.io.",
            "sanity-cdn.com",
            "ppsg7ml5.apicdn.sanity.io",
        ] {
            assert!(
                matches!(
                    HostPolicy::of(name),
                    Some(HostPolicy::RefusedInert { reason }) if !reason.is_empty()
                ),
                "{name}"
            );
            assert!(
                super::refused(name),
                "an inert host is still refused: {name}"
            );
        }
        for name in [
            "modules.sanity-cdn.com",
            "x.core.sanity-cdn.com",
            "sanity-cdn.work",
            "sentry.sanity.io",
        ] {
            assert_eq!(HostPolicy::of(name), None, "{name}");
        }
        assert_eq!(
            HostPolicy::of("e2eproj1.api.sanity.work"),
            Some(HostPolicy::Serve)
        );
    }

    /// Sanity's asset CDN hosts are intercepted and forwarded to Liberty
    /// (exact hosts only; subdomains are refused).
    #[test]
    fn intercepted_cdn_host_reaches_liberty() {
        for host in ["cdn.sanity.work", "cdn.sanity.io", "CDN.Sanity.IO."] {
            assert_eq!(HostPolicy::of(host), Some(HostPolicy::Serve), "{host}");
            assert!(InterceptedHost::covering(host).is_some(), "{host}");
            assert!(!super::refused(host), "{host}");
        }
        for sub in ["x.cdn.sanity.work", "x.cdn.sanity.io"] {
            assert_eq!(HostPolicy::of(sub), None, "{sub}");
            assert!(InterceptedHost::covering(sub).is_none(), "{sub}");
            assert!(super::refused(sub), "{sub}");
        }
    }

    /// The built Studio's default document loads the Inter web fonts from
    /// it (`font-display: swap`); first seen as an unknown refusal that
    /// failed the stage.
    #[test]
    fn the_studio_font_host_is_refused_inert() {
        assert!(matches!(
            HostPolicy::of("studio-static.sanity.io"),
            Some(HostPolicy::RefusedInert { reason }) if reason.contains("Inter")
        ));
    }

    #[test]
    fn preview_host_is_intercepted_not_refused() {
        let host = super::PREVIEW_HOST;
        assert_eq!(HostPolicy::of(host), Some(HostPolicy::ServePreview));
        assert_eq!(
            HostPolicy::of("TEST-STUDIO-PREVIEW-IFRAME.SANITY.DEV."),
            Some(HostPolicy::ServePreview)
        );
        assert!(!super::refused(host), "{host} must be served, not refused");
        assert!(super::is_preview_host(&format!("{host}:443")));
        assert_eq!(
            HostPolicy::of(&format!("sub.{host}")),
            None,
            "only the exact preview host is served"
        );
        assert!(super::refused(&format!("sub.{host}")));
        assert!(
            !super::INTERCEPT_SUFFIXES.contains(&host),
            "INTERCEPT_SUFFIXES is Liberty's API suffixes and must not contain {host}"
        );
    }

    #[test]
    fn preview_iframe_hosted_project_is_refused_inert_with_reason() {
        let host = "ppsg7ml5.apicdn.sanity.io";
        assert!(
            matches!(
                HostPolicy::of(host),
                Some(HostPolicy::RefusedInert { reason })
                    if reason.contains("ppsg7ml5") && !reason.is_empty()
            ),
            "expected RefusedInert with reason for {host}, got {:?}",
            HostPolicy::of(host)
        );
        assert!(super::refused(host));
        assert_eq!(HostPolicy::of("other.apicdn.sanity.io"), None);
    }

    #[test]
    fn dns_patterns_put_the_wildcard_first() {
        let patterns: Vec<_> = InterceptedHost::all()
            .flat_map(InterceptedHost::dns_patterns)
            .collect();
        assert_eq!(
            patterns,
            [
                "*.api.sanity.work",
                "api.sanity.work",
                "*.api.sanity.io",
                "api.sanity.io",
                "cdn.sanity.work",
                "cdn.sanity.io",
            ]
        );
    }
}
