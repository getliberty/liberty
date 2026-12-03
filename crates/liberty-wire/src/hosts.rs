//! The API host suffixes and their asset CDN hosts: the single source for
//! the server's defaults and for the tooling that redirects Sanity's hosts
//! to Liberty; and the one host-name matcher both use.

/// The suffix Liberty serves out of the box: `<projectId>.localhost`.
pub const LOCAL_API_SUFFIX: &str = "localhost";

/// One of Sanity's API host suffixes and the asset CDN host that goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SanityHosts {
    /// The API suffix: `<projectId>.<api>` addresses a project.
    pub api: &'static str,
    /// The host `@sanity/image-url` and `@sanity/client` build asset URLs on
    /// for a project of that API (`https://api.` becomes `https://cdn.`).
    pub cdn: &'static str,
}

/// Sanity's own hosts (`api.sanity.io` and the staging `api.sanity.work`):
/// the one table of them, staging first. The server answers for them only
/// when told to.
pub const SANITY_HOSTS: [SanityHosts; 2] = [
    SanityHosts {
        api: "api.sanity.work",
        cdn: "cdn.sanity.work",
    },
    SanityHosts {
        api: "api.sanity.io",
        cdn: "cdn.sanity.io",
    },
];

/// The API column of [`SANITY_HOSTS`], in its order: the suffixes the
/// interception harness redirects.
pub const SANITY_API_SUFFIXES: &[&str] = &host_column(SANITY_HOSTS, HostColumn::Api);

/// The asset CDN column of [`SANITY_HOSTS`], in its order: the exact CDN
/// hosts the interception harness redirects.
pub const SANITY_CDN_SUFFIXES: &[&str] = &host_column(SANITY_HOSTS, HostColumn::Cdn);

#[derive(Clone, Copy)]
enum HostColumn {
    Api,
    Cdn,
}

const fn host_column<const N: usize>(
    hosts: [SanityHosts; N],
    which: HostColumn,
) -> [&'static str; N] {
    let mut column = [""; N];
    let mut index = 0;
    while index < N {
        column[index] = match which {
            HostColumn::Api => hosts[index].api,
            HostColumn::Cdn => hosts[index].cdn,
        };
        index += 1;
    }
    column
}

/// The CDN host of a Sanity API suffix (ASCII case-insensitive); `None` for
/// any other suffix. O(suffixes), no allocation.
pub fn sanity_cdn_host(api_suffix: &str) -> Option<&'static str> {
    SANITY_HOSTS
        .iter()
        .find(|hosts| hosts.api.eq_ignore_ascii_case(api_suffix))
        .map(|hosts| hosts.cdn)
}

/// A host name as a `Host` header, a TLS server name or a DNS query gives
/// it, borrowed: a numeric `:port` and trailing dots are ignored, and suffixes
/// match ASCII case-insensitively. The one matcher the server's host routing
/// and the interception harness share, so they cannot disagree about a host.
/// Matching allocates nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostName<'a>(&'a str);

/// Where a host lies relative to a suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Within<'a> {
    /// The host is the suffix itself.
    Itself,
    /// The labels before the suffix (without the separating dot, case as
    /// given); empty for a host like `.localhost`.
    Below(&'a str),
}

impl<'a> HostName<'a> {
    /// `host` without a numeric `:port` and trailing dots
    /// (`P1.localhost.:7350` reads as `P1.localhost`). An empty port
    /// (`host:`) is no port: the colon stays, so the name matches nothing.
    pub fn parse(host: &'a str) -> Self {
        let host = host.trim_end_matches('.');
        let host = match host.rsplit_once(':') {
            Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                name
            }
            _ => host,
        };
        Self(host.trim_end_matches('.'))
    }

    /// The name, case as given.
    pub fn as_str(self) -> &'a str {
        self.0
    }

    /// Where the host lies relative to `suffix`; `None` when it is neither
    /// the suffix nor below it.
    pub fn within(self, suffix: &str) -> Option<Within<'a>> {
        let start = self.0.len().checked_sub(suffix.len())?;
        let tail = self.0.get(start..)?;
        if !tail.eq_ignore_ascii_case(suffix) {
            return None;
        }
        if start == 0 {
            return Some(Within::Itself);
        }
        self.0[..start].strip_suffix('.').map(Within::Below)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HostName, SANITY_API_SUFFIXES, SANITY_CDN_SUFFIXES, SANITY_HOSTS, Within, sanity_cdn_host,
    };

    #[test]
    fn each_sanity_api_suffix_has_its_cdn_host() {
        for ((hosts, api), cdn) in SANITY_HOSTS
            .iter()
            .zip(SANITY_API_SUFFIXES)
            .zip(SANITY_CDN_SUFFIXES)
        {
            assert_eq!(&hosts.api, api);
            assert_eq!(&hosts.cdn, cdn);
            assert_eq!(
                hosts.api.strip_prefix("api."),
                hosts.cdn.strip_prefix("cdn.")
            );
        }
        assert_eq!(SANITY_API_SUFFIXES.len(), SANITY_HOSTS.len());
        assert_eq!(SANITY_CDN_SUFFIXES.len(), SANITY_HOSTS.len());
        assert_eq!(sanity_cdn_host("API.Sanity.IO"), Some("cdn.sanity.io"));
        assert_eq!(sanity_cdn_host("localhost"), None);
    }

    #[test]
    fn parse_ignores_the_port_and_trailing_dots() {
        for host in [
            "P1.localhost",
            "P1.localhost:7350",
            "P1.localhost.",
            "P1.localhost.:7350",
        ] {
            assert_eq!(HostName::parse(host).as_str(), "P1.localhost", "{host}");
        }
        assert_eq!(HostName::parse("localhost:").as_str(), "localhost:");
        assert_eq!(HostName::parse("localhost:").within("localhost"), None);
    }

    #[test]
    fn within_splits_off_the_suffix_case_insensitively() {
        let within = |host, suffix| HostName::parse(host).within(suffix);
        assert_eq!(within("localhost", "localhost"), Some(Within::Itself));
        assert_eq!(
            within("E2E.LocalHost:7350", "localhost"),
            Some(Within::Below("E2E"))
        );
        assert_eq!(
            within("a.b.api.sanity.io", "api.sanity.io"),
            Some(Within::Below("a.b"))
        );
        assert_eq!(within(".localhost", "localhost"), Some(Within::Below("")));
        assert_eq!(
            within("hé.localhost", "localhost"),
            Some(Within::Below("hé"))
        );
        assert_eq!(within("evillocalhost", "localhost"), None);
        assert_eq!(within("localhost.evil.org", "localhost"), None);
        assert_eq!(within("éhost", "localhost"), None);
        assert_eq!(within("", "localhost"), None);
    }
}
