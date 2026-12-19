//! The generated Playwright overlay fails closed: every Chromium launch is
//! intercepted, every Sanity-owned domain maps to the bridge, and proxies
//! are off; a discovery's overlay never replaces a run's. The DNS shim:
//! `intercept_fail_closed.rs`.

use camino::Utf8Path;
use xtask::intercept::{self, E2eSession, SANITY_OWNED_SUFFIXES, TestCa};

#[test]
fn overlay_intercepts_every_chromium_launch_and_every_sanity_domain() {
    let dir = tempfile::tempdir().unwrap();
    let e2e = Utf8Path::from_path(dir.path()).unwrap();
    let ca = TestCa {
        cert_pem: String::new(),
        key_pem: String::new(),
        spki_sha256_b64: "c3BraS1zaGEyNTYtb2YtdGhlLWJyaWRnZS1jYQ==".into(),
    };

    let overlay = std::fs::read_to_string(
        intercept::write_playwright_overlay(e2e, &ca, E2eSession::Run { proxy_port: 8443 })
            .unwrap(),
    )
    .unwrap();

    // The upstream globalSetup launches Chromium with no options at all.
    assert!(overlay.contains("chromium.launch = (options) => launch(withInterceptArgs(options));"));
    assert!(overlay.contains("chromium.launchPersistentContext = "));
    assert!(overlay.contains("export const proxyPort = 8443;"));
    assert!(overlay.contains("export function launchViaRelay("));
    for suffix in SANITY_OWNED_SUFFIXES {
        assert!(
            overlay.contains(&format!("MAP *.{suffix} 127.0.0.1:8443")),
            "{suffix}"
        );
        assert!(
            overlay.contains(&format!("MAP {suffix} 127.0.0.1:8443")),
            "{suffix}"
        );
    }
}

#[test]
fn overlay_disables_chromium_proxies() {
    let dir = tempfile::tempdir().unwrap();
    let e2e = Utf8Path::from_path(dir.path()).unwrap();
    let ca = TestCa {
        cert_pem: String::new(),
        key_pem: String::new(),
        spki_sha256_b64: "c3Bracw==".into(),
    };
    let overlay = std::fs::read_to_string(
        intercept::write_playwright_overlay(e2e, &ca, E2eSession::Run { proxy_port: 8443 })
            .unwrap(),
    )
    .unwrap();
    assert!(overlay.contains(r#""--no-proxy-server""#), "{overlay}");
}

/// A discovery (`cargo xtask tidy`, `fetch`) runs outside the Studio e2e
/// machine lock, so it can overlap a run of the same checkout. Rewriting the
/// run's overlay sent every Playwright worker started afterwards to the
/// discovery's proxy port (443 by default) instead of the run's: the Studio
/// showed "Network error" and the cases failed.
#[test]
fn a_discovery_never_rewrites_the_files_of_a_run_in_progress() {
    let dir = tempfile::tempdir().unwrap();
    let e2e = Utf8Path::from_path(dir.path()).unwrap();
    let ca = TestCa {
        cert_pem: String::new(),
        key_pem: String::new(),
        spki_sha256_b64: "c3Bracw==".into(),
    };

    let session = E2eSession::Run { proxy_port: 18443 };
    let run = intercept::write_playwright_overlay(e2e, &ca, session).unwrap();
    let discovery = intercept::write_playwright_overlay(e2e, &ca, E2eSession::Discovery).unwrap();

    assert_ne!(run, discovery);
    let overlay = std::fs::read_to_string(&run).unwrap();
    assert!(overlay.contains("127.0.0.1:18443"), "{overlay}");
    assert!(!overlay.contains("127.0.0.1:443"), "{overlay}");
    let artifacts = Utf8Path::new("/artifacts");
    for (what, file) in [
        (
            "refused-hosts log",
            E2eSession::refused_log as fn(_, _) -> _,
        ),
        ("listing", E2eSession::listing),
        ("listing log", E2eSession::listing_log),
    ] {
        assert_ne!(
            file(session, artifacts),
            file(E2eSession::Discovery, artifacts),
            "the {what}"
        );
    }
}

/// A discovery only lists the cases: its overlay maps no host and trusts no
/// certificate, and a browser launched under it fails instead of reaching
/// the network (fail closed: no rule means no interception).
#[test]
fn a_discovery_overlay_maps_nothing_and_launches_no_browser() {
    let dir = tempfile::tempdir().unwrap();
    let e2e = Utf8Path::from_path(dir.path()).unwrap();
    let ca = TestCa {
        cert_pem: String::new(),
        key_pem: String::new(),
        spki_sha256_b64: "c3Bracw==".into(),
    };

    let overlay = std::fs::read_to_string(
        intercept::write_playwright_overlay(e2e, &ca, E2eSession::Discovery).unwrap(),
    )
    .unwrap();

    for absent in [
        "MAP ",
        "launchViaRelay",
        "export const proxyPort",
        "--host-resolver-rules",
        "--ignore-certificate-errors-spki-list",
    ] {
        assert!(!overlay.contains(absent), "{absent}: {overlay}");
    }
    assert!(
        overlay.contains("chromium.launch = launchesNoBrowser;")
            && overlay.contains("chromium.launchPersistentContext = launchesNoBrowser;"),
        "{overlay}"
    );
}
