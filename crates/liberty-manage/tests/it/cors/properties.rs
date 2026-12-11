//! The CORS origin model: normalisation as the Sanity CLI's
//! `filterAndValidateOrigin` (MGMT-R §3.1), wildcard matching as Sanity's
//! CORS docs describe it (MGMT-R §3.2), and the compiled set against a scan
//! of its rules one by one.

use http::HeaderValue;
use liberty_manage::cors::{CorsDecision, CorsOrigin, CorsRule, OriginError, OriginSet};
use proptest::prelude::*;

fn origin(text: &str) -> CorsOrigin {
    CorsOrigin::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"))
}

fn set(rules: &[(&str, bool)]) -> OriginSet {
    OriginSet::new(rules.iter().map(|&(text, credentials)| {
        CorsRule::new(origin(text), credentials).unwrap_or_else(|error| panic!("{text}: {error}"))
    }))
}

fn decide(set: &OriginSet, request: &str) -> CorsDecision {
    set.decide(&HeaderValue::from_str(request).unwrap_or_else(|error| panic!("{error}")))
}

const ALLOW: CorsDecision = CorsDecision::Allow { credentials: false };
const ALLOW_CREDENTIALS: CorsDecision = CorsDecision::Allow { credentials: true };

/// Inputs and the text the CLI sends for them, from running
/// `filterAndValidateOrigin`'s body under Node 24 (MGMT-R §3.1 table).
#[test]
fn normalise_matches_cli_filter_and_validate_origin() {
    for (input, normalised) in [
        ("https://Example.com:443/", "https://example.com"),
        ("http://localhost:80", "http://localhost"),
        ("https://example.com:8443", "https://example.com:8443"),
        ("HTTPS://A.COM", "https://a.com"),
        ("http://x.com:443", "http://x.com"),
        ("https://bücher.ch", "https://xn--bcher-kva.ch"),
        ("http://[::1]:3000", "http://[::1]:3000"),
        ("http://0x7f.1", "http://127.0.0.1"),
        ("http://localhost:03000", "http://localhost:3000"),
        (" https://x.com ", "https://x.com"),
        ("chrome-extension://abc", "chrome-extension://abc"),
        ("https://*.example.com", "https://*.example.com"),
        ("https://*.Example.com/", "https://*.example.com"),
        ("https://foo*.example.com", "https://foo*.example.com"),
        ("https://*.*.ex.com", "https://*.*.ex.com"),
        ("http://a**.com", "http://a**.com"),
        ("http://*:3000", "http://*:3000"),
        ("*", "*"),
        ("null", "null"),
        ("file:///*", "file:///*"),
    ] {
        assert_eq!(origin(input).as_str(), normalised, "{input}");
        assert_eq!(
            origin(normalised).as_str(),
            normalised,
            "stored text re-parses as itself"
        );
    }
}

/// Where the CLI drops a path, query or user info, the server refuses it, as
/// Sanity's projects API refuses an origin with a path (MGMT-R §2.5).
#[test]
fn origins_that_are_not_scheme_host_port_are_refused() {
    for input in [
        "example.com",
        "localhost:3333",
        "mailto:a@b",
        "https://",
        "https://a.example/path",
        "https://x.com?q",
        "https://x.com#f",
        "https://u:p@x.com",
        "https://a.com:99999",
        "https://a.com:*/x",
        "https://a.com/:*",
        "https://a-wild-card-r3pl4c3m3n7-a.com",
    ] {
        assert!(
            matches!(CorsOrigin::parse(input), Err(OriginError::Invalid { .. })),
            "{input}"
        );
    }
    for input in ["", "  "] {
        assert_eq!(CorsOrigin::parse(input), Err(OriginError::Blank));
    }
    for input in ["file:///tmp", "file://", "file:///*/x"] {
        assert_eq!(
            CorsOrigin::parse(input),
            Err(OriginError::LocalFileNotWildcard)
        );
    }
}

#[test]
fn wildcard_subdomain_matches_one_label_only() {
    let origins = set(&[("https://*.example.com", false)]);
    assert_eq!(decide(&origins, "https://a.example.com"), ALLOW);
    assert_eq!(decide(&origins, "https://a-b.example.com"), ALLOW);
    for request in [
        "https://a.b.example.com",
        "https://example.com",
        "https://.example.com",
        "http://a.example.com",
        "https://a.example.com:8443",
        "https://a.example.com.evil.test",
        "https://evil.test/a.example.com",
        "https://a.example.com@evil.test",
    ] {
        assert_eq!(decide(&origins, request), CorsDecision::Deny, "{request}");
    }
    let partial = set(&[("https://foo*.example.com", false)]);
    assert_eq!(decide(&partial, "https://foobar.example.com"), ALLOW);
    assert_eq!(
        decide(&partial, "https://foo.example.com"),
        CorsDecision::Deny
    );
    assert_eq!(
        decide(&partial, "https://foo.bar.example.com"),
        CorsDecision::Deny
    );
}

#[test]
fn port_wildcard() {
    assert_eq!(origin("http://localhost:*").as_str(), "http://localhost:*");
    assert_eq!(
        origin("https://*.example.com:*/").as_str(),
        "https://*.example.com:*"
    );
    let origins = set(&[("http://localhost:*", true)]);
    for request in [
        "http://localhost:3000",
        "http://localhost:8080",
        "http://localhost",
    ] {
        assert_eq!(decide(&origins, request), ALLOW_CREDENTIALS, "{request}");
    }
    for request in [
        "https://localhost:3000",
        "http://localhost.evil.test:3000",
        "http://localhost:",
        "http://localhost:+80",
        "http://localhost:99999",
    ] {
        assert_eq!(decide(&origins, request), CorsDecision::Deny, "{request}");
    }
}

#[test]
fn blanket_wildcard_with_credentials_is_400() {
    let error = CorsRule::new(origin("*"), true).err();
    assert_eq!(error, Some(OriginError::BlanketWildcardWithCredentials));
    assert_eq!(
        error.map(|error| error.to_string()).as_deref(),
        Some(
            "A blanket wildcard origin \"*\" cannot allow credentials. Set allowCredentials to false, or use a specific origin."
        )
    );
    let origins = set(&[("*", false)]);
    for request in ["https://any.test", "null", "http://localhost:3333"] {
        assert_eq!(decide(&origins, request), ALLOW, "{request}");
    }
}

#[test]
fn allow_credentials_false_allows_without_credentials() {
    let origins = set(&[
        ("https://plain.test", false),
        ("https://*.plain.test", false),
        ("https://studio.test", true),
    ]);
    assert_eq!(decide(&origins, "https://plain.test"), ALLOW);
    assert_eq!(decide(&origins, "https://a.plain.test"), ALLOW);
    assert_eq!(decide(&origins, "https://studio.test"), ALLOW_CREDENTIALS);
    // Any matching rule that allows credentials wins.
    let overlapping = set(&[
        ("*", false),
        ("https://a.*.test", false),
        ("https://*.studio.test", true),
    ]);
    assert_eq!(
        decide(&overlapping, "https://a.studio.test"),
        ALLOW_CREDENTIALS
    );
    assert_eq!(decide(&overlapping, "https://other.test"), ALLOW);
}

#[test]
fn exact_lookup_is_case_and_port_exact() {
    let origins = set(&[
        ("https://studio.test", true),
        ("null", false),
        ("file:///*", false),
    ]);
    assert_eq!(decide(&origins, "https://studio.test"), ALLOW_CREDENTIALS);
    for request in [
        "https://Studio.test",
        "https://studio.test:443",
        "https://studio.test:8443",
        "http://studio.test",
        "https://studio.test/",
        "https://studio.tes",
    ] {
        assert_eq!(decide(&origins, request), CorsDecision::Deny, "{request}");
    }
    assert_eq!(decide(&origins, "null"), ALLOW);
    assert_eq!(decide(&origins, "file://"), ALLOW);
    assert_eq!(
        decide(&OriginSet::default(), "https://studio.test"),
        CorsDecision::Deny
    );
}

/// Stored origins and requests drawn from one tiny alphabet, so several
/// rules often match one request.
fn stored_origin() -> impl Strategy<Value = String> {
    let label = prop_oneof![Just("a"), Just("b"), Just("*"), Just("a*")];
    let port = prop_oneof![
        3 => Just(""),
        1 => Just(":8080"),
        2 => Just(":*"),
    ];
    prop_oneof![
        6 => (scheme(), prop::collection::vec(label, 1..3), port)
            .prop_map(|(scheme, labels, port)| format!("{scheme}://{}{port}", labels.join("."))),
        1 => prop_oneof![Just("*".to_owned()), Just("null".to_owned()), Just("file:///*".to_owned())],
    ]
}

fn request_origin() -> impl Strategy<Value = String> {
    let label = prop_oneof![Just("a"), Just("b"), Just("ab")];
    let port = prop_oneof![3 => Just(""), 1 => Just(":8080")];
    prop_oneof![
        8 => (scheme(), prop::collection::vec(label, 1..3), port)
            .prop_map(|(scheme, labels, port)| format!("{scheme}://{}{port}", labels.join("."))),
        1 => prop_oneof![Just("null".to_owned()), Just("file://".to_owned())],
    ]
}

fn scheme() -> impl Strategy<Value = &'static str> {
    prop_oneof![4 => Just("https"), 1 => Just("http")]
}

proptest! {
    /// The compiled set answers what asking each rule alone and combining
    /// the answers (allowed by any, credentials from any) answers.
    #[test]
    fn set_decision_equals_linear_scan(
        stored in prop::collection::vec((stored_origin(), any::<bool>()), 0..8),
        request in request_origin(),
    ) {
        let rules: Vec<CorsRule> = stored
            .iter()
            .map(|(text, credentials)| {
                let credentials = *credentials && text != "*";
                CorsRule::new(origin(text), credentials)
                    .unwrap_or_else(|error| panic!("{text}: {error}"))
            })
            .collect();
        let header = HeaderValue::from_str(&request).unwrap_or_else(|error| panic!("{error}"));
        let scan = rules.iter().fold(CorsDecision::Deny, |decision, rule| {
            match (decision, OriginSet::new([rule.clone()]).decide(&header)) {
                (CorsDecision::Deny, alone) | (alone, CorsDecision::Deny) => alone,
                (CorsDecision::Allow { credentials: a }, CorsDecision::Allow { credentials: b }) => {
                    CorsDecision::Allow { credentials: a || b }
                }
            }
        });
        prop_assert_eq!(OriginSet::new(rules).decide(&header), scan);
    }
}
