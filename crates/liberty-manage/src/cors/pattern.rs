//! Wildcard origins (`https://*.example.com`, `http://localhost:*`) compiled
//! once and matched against a request's `Origin` header (MGMT-R §3.2): a
//! host `*` fills one label or part of one, never a dot; a port `*` fills any
//! port; the scheme matches exactly, and a missing port only the default.

use std::fmt;

use liberty_core::OriginParts;

/// The port of a stored origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PortPattern {
    /// No port: the scheme's default port only.
    Default,
    /// This port only.
    Exact(u16),
    /// `:*`: any port, the default one included.
    Any,
}

impl PortPattern {
    fn matches(self, port: Option<u16>) -> bool {
        match self {
            Self::Default => port.is_none(),
            Self::Exact(expected) => port == Some(expected),
            Self::Any => true,
        }
    }
}

impl fmt::Display for PortPattern {
    /// The origin's port suffix: nothing, `:8443` or `:*`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => Ok(()),
            Self::Exact(port) => write!(f, ":{port}"),
            Self::Any => f.write_str(":*"),
        }
    }
}

/// A normalised wildcard origin, split for matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OriginPattern {
    scheme: Box<str>,
    /// The host's labels, left to right; a label may hold `*`.
    labels: Box<[Box<str>]>,
    /// The host's text before its first `*` and after its last one (the
    /// whole host and nothing when it has none): a two-compare reject that
    /// answers most misses before the label walk.
    host_prefix: Box<str>,
    host_suffix: Box<str>,
    port: PortPattern,
}

impl OriginPattern {
    /// `scheme` and `host` as normalised by [`super::CorsOrigin::parse`].
    pub(super) fn new(scheme: &str, host: &str, port: PortPattern) -> Self {
        let (host_prefix, host_suffix) = match (host.split_once('*'), host.rsplit_once('*')) {
            (Some((prefix, _)), Some((_, suffix))) => (prefix, suffix),
            _ => (host, ""),
        };
        Self {
            scheme: scheme.into(),
            labels: host.split('.').map(Box::from).collect(),
            host_prefix: host_prefix.into(),
            host_suffix: host_suffix.into(),
            port,
        }
    }

    /// Whether `origin` matches. `O(|host|)` for the usual one `*` per
    /// label; `O(|label|·k)` per label with `k` stars.
    pub(super) fn matches(&self, origin: &RequestOrigin<'_>) -> bool {
        self.scheme.as_ref() == origin.parts.scheme
            && self.port.matches(origin.parts.port)
            && origin.labels == self.labels.len()
            && origin.parts.host.starts_with(self.host_prefix.as_ref())
            && origin.parts.host.ends_with(self.host_suffix.as_ref())
            && self
                .labels
                .iter()
                .zip(origin.parts.host.split('.'))
                .all(|(pattern, label)| label_matches(pattern, label))
    }
}

/// A request's `Origin` header split into scheme, host and port by
/// [`OriginParts`] (the one structural origin splitter in `liberty-core`),
/// plus its host label count.
#[derive(Debug, Clone, Copy)]
pub(super) struct RequestOrigin<'a> {
    parts: OriginParts<'a>,
    /// The number of labels in `parts.host`.
    labels: usize,
}

impl<'a> RequestOrigin<'a> {
    /// `O(|origin|)`; `origin` is visible ASCII (`HeaderValue::to_str`).
    pub(super) fn parse(origin: &'a str) -> Option<Self> {
        let parts = OriginParts::parse(origin)?;
        let labels = parts.host.bytes().filter(|&b| b == b'.').count() + 1;
        Some(Self { parts, labels })
    }
}

/// Whether one host label matches a pattern label, where each `*` stands for
/// one or more bytes. Greedy leftmost search is exact for `*`-only globs:
/// matching each literal piece as early as possible leaves the most room for
/// the rest. `O(|label|·k)` for `k` stars.
fn label_matches(pattern: &str, label: &str) -> bool {
    let Some((first, after_first)) = pattern.split_once('*') else {
        return pattern == label;
    };
    let (middle, last) = after_first
        .rsplit_once('*')
        .map_or((None, after_first), |(middle, last)| (Some(middle), last));
    let Some(mut rest) = label
        .strip_prefix(first)
        .and_then(|rest| rest.strip_suffix(last))
    else {
        return false;
    };
    for piece in middle.into_iter().flat_map(|middle| middle.split('*')) {
        let Some(found) = rest.get(1..).and_then(|after| after.find(piece)) else {
            return false;
        };
        rest = &rest[1 + found + piece.len()..];
    }
    !rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::label_matches;

    #[test]
    fn each_star_fills_at_least_one_byte_of_one_label() {
        for (pattern, label, expected) in [
            ("*", "a", true),
            ("*", "", false),
            ("foo*", "foobar", true),
            ("foo*", "foo", false),
            ("*bar", "foobar", true),
            ("f*r", "fr", false),
            ("f*o*r", "foobar", true),
            ("f*o*r", "for", false),
            ("a*b*c", "abbbc", true),
            ("a*b*c", "abbc", false),
            ("a*b*c", "abc", false),
            ("**", "ab", true),
            ("**", "a", false),
            ("ab", "ab", true),
            ("ab", "abc", false),
        ] {
            assert_eq!(
                label_matches(pattern, label),
                expected,
                "{pattern} vs {label}"
            );
        }
    }
}
