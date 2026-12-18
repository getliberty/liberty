//! The GROQ version a test declares, and which [`GroqVersion`] of the
//! engine runs it.
//!
//! A requirement the pinned version (`groq_version` in
//! `conformance/upstream.toml`) satisfies runs as [`GroqVersion::Modern`].
//! The legacy cases declare `"0.1"`, which semver reads as `^0.1`. They run as
//! [`GroqVersion::Legacy`], the dialect old API versions are served. A
//! requirement neither satisfies is skipped with the requirement as the
//! reason.

use liberty_groq::GroqVersion;
use semver::{Version, VersionReq};
use serde::{Deserialize, Deserializer};

/// A test's declared version requirement, parsed when the suite loads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum DeclaredVersion {
    /// No requirement: the test applies to every version.
    #[default]
    Any,
    /// The test applies only to versions matching this.
    Requires(VersionReq),
}

impl<'de> Deserialize<'de> for DeclaredVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Option::<String>::deserialize(deserializer)?;
        match text {
            None => Ok(Self::Any),
            Some(text) => VersionReq::parse(&text)
                .map(Self::Requires)
                .map_err(|error| {
                    serde::de::Error::custom(format!("version requirement `{text}`: {error}"))
                }),
        }
    }
}

/// Which engine version runs a test, if any.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Applicability {
    /// The test runs with this GROQ version.
    Applies(GroqVersion),
    /// The test requires a version neither the pin nor the legacy dialect
    /// satisfies.
    Requires(VersionReq),
}

impl DeclaredVersion {
    /// Judges the requirement against `target`, the suite's pinned version,
    /// then against the legacy dialect's version.
    pub(super) fn applicability(&self, target: &Version) -> Applicability {
        match self {
            Self::Any => Applicability::Applies(GroqVersion::Modern),
            Self::Requires(requirement) if requirement.matches(target) => {
                Applicability::Applies(GroqVersion::Modern)
            }
            Self::Requires(requirement)
                if requirement.matches(&GroqVersion::Legacy.spec_version()) =>
            {
                Applicability::Applies(GroqVersion::Legacy)
            }
            Self::Requires(requirement) => Applicability::Requires(requirement.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_groq::GroqVersion;
    use semver::Version;

    use super::{Applicability, DeclaredVersion};

    fn declared(json: &str) -> serde_json::Result<DeclaredVersion> {
        serde_json::from_str(json)
    }

    const TARGET: Version = Version::new(1, 2, 0);

    #[test]
    fn absent_version_applies() {
        let any = declared("null").expect("null parses");
        assert_eq!(any, DeclaredVersion::Any);
        assert_eq!(
            any.applicability(&TARGET),
            Applicability::Applies(GroqVersion::Modern)
        );
    }

    #[test]
    fn legacy_requirement_runs_the_legacy_dialect() {
        let legacy = declared("\"0.1\"").expect("0.1 parses");
        assert_eq!(
            legacy.applicability(&TARGET),
            Applicability::Applies(GroqVersion::Legacy)
        );
    }

    #[test]
    fn newer_requirements_are_judged_against_the_pin() {
        let newer = declared("\">= 1.2\"").expect("parses");
        assert_eq!(
            newer.applicability(&TARGET),
            Applicability::Applies(GroqVersion::Modern)
        );
        let newest = declared("\">= 1.3\"").expect("parses");
        assert!(matches!(
            newest.applicability(&TARGET),
            Applicability::Requires(_)
        ));
    }

    #[test]
    fn malformed_requirement_is_an_error() {
        let error = declared("\"not a version\"").expect_err("malformed");
        assert!(error.to_string().contains("not a version"), "{error}");
    }
}
