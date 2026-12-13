//! Unit tests of `config/cors.rs`.

use super::*;

fn entry(text: &str) -> Result<ProjectOrigin, ProjectOriginError> {
    text.parse()
}

fn origin(text: &str) -> Origin {
    text.parse().unwrap()
}

#[test]
fn entries_are_a_project_and_an_origin() {
    let parsed = entry("p1=http://localhost:3000").unwrap();
    assert_eq!(
        (parsed.project.as_str(), parsed.origin.as_str()),
        ("p1", "http://localhost:3000")
    );
    for good in [
        "p1=https://studio.example.com",
        "p1=http://[::1]:8080",
        "p1=https://a.test:80",
    ] {
        assert!(entry(good).is_ok(), "{good}");
    }
    assert!(matches!(
        entry("http://localhost:3000"),
        Err(ProjectOriginError::NoProject(_))
    ));
    assert!(matches!(
        entry("no-equals"),
        Err(ProjectOriginError::NoProject(_))
    ));
    assert!(matches!(
        entry("P 1=http://a"),
        Err(ProjectOriginError::InvalidProject(..))
    ));
    for bad in ["localhost:3000", "http://a/b", "http://u@host"] {
        let text = format!("p1={bad}");
        assert!(
            matches!(
                entry(&text),
                Err(ProjectOriginError::InvalidOrigin(_, OriginError::Shape))
            ),
            "{bad}"
        );
    }
}

/// An entry's origin follows `liberty_core::Origin` (its rules are tested
/// there), trimmed, and the refusal names the entry and the fix.
#[test]
fn an_entry_refuses_an_origin_no_browser_sends_with_the_fix() {
    assert_eq!(
        entry("p1= http://localhost:3000 ").unwrap().origin.as_str(),
        "http://localhost:3000"
    );
    assert!(matches!(
        entry("p1=http://*"),
        Err(ProjectOriginError::InvalidOrigin(_, OriginError::Wildcard))
    ));
    let message = entry("p1=http://localhost:80").unwrap_err().to_string();
    assert!(message.contains("p1=http://localhost:80"), "{message}");
    assert!(message.contains("write http://localhost"), "{message}");
}

fn config(permissive: bool, origins: &[&str]) -> CorsConfig {
    CorsConfig {
        cors_origins: origins.iter().map(|o| entry(o).unwrap()).collect(),
        cors_dev_permissive: permissive,
    }
}

#[test]
fn permissive_cors_needs_a_loopback_bind_and_no_allowlist() {
    let loopback: SocketAddr = "127.0.0.1:7350".parse().unwrap();
    let public: SocketAddr = "0.0.0.0:7350".parse().unwrap();
    assert_eq!(
        config(true, &[]).policy(loopback),
        Ok(CorsPolicy::DevPermissive)
    );
    assert_eq!(
        config(true, &[]).policy(public),
        Err(CorsConfigError::PermissiveOnPublicBind(public))
    );
    assert_eq!(
        config(true, &["p1=http://a"]).policy(loopback),
        Err(CorsConfigError::PermissiveWithOrigins)
    );
}

#[test]
fn the_allowlist_groups_origins_by_project_on_any_bind() {
    let public: SocketAddr = "0.0.0.0:7350".parse().unwrap();
    let policy = config(false, &["p1=http://a", "p2=http://b", "p1=http://c"])
        .policy(public)
        .unwrap();
    let p = |id: &str| id.parse::<ProjectId>().unwrap();
    let expected = BTreeMap::from([
        (
            p("p1"),
            BTreeSet::from([origin("http://a"), origin("http://c")]),
        ),
        (p("p2"), BTreeSet::from([origin("http://b")])),
    ]);
    assert_eq!(policy, CorsPolicy::Allowlist(expected));
}
