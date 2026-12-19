//! The generated Node DNS shim fails closed: no suite process may reach a
//! real Sanity host. The tests run a real `node` (the Studio e2e suite needs
//! it anyway). The Playwright overlay: `intercept_overlay.rs`.

use std::process::Command;

use camino::Utf8Path;
use liberty_wire::hosts::SANITY_API_SUFFIXES;
use xtask::intercept::{self, PROXY_PORT_ENV, REFUSED_LOG_ENV};

/// A host the interception harness serves: a project subdomain of a served suffix.
fn served_host() -> String {
    format!("e2eproj1.{}", SANITY_API_SUFFIXES[0])
}

/// Looks up each host with both `dns.lookup` APIs and prints one line per host:
/// `<host> <callback result> <promise result>`.
const LOOKUPS: &str = r#"
import dns from "node:dns";
const show = (error, address) => (error ? error.code : address);
for (const host of process.argv.slice(1)) {
  const callback = await new Promise((resolve) =>
    dns.lookup(host, (error, address) => resolve(show(error, address))),
  );
  const promise = await dns.promises
    .lookup(host)
    .then(({ address }) => address, (error) => error.code);
  console.log(host, callback, promise);
}
"#;

#[test]
fn dns_shim_refuses_non_served_sanity_hosts_and_records_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    let dns_shim = intercept::write_dns_shim(root).unwrap();
    let refused_log = root.join("refused.log");
    let served = served_host();
    let served_line = format!("{served} 127.0.0.1 127.0.0.1");

    let output = Command::new("node")
        .arg("--import")
        .arg(dns_shim.as_str())
        .args(["--input-type=module", "-e", LOOKUPS, "--"])
        .args([
            served.as_str(),
            "core.sanity-cdn.com",
            "Design-System-Static.Sanity.IO.",
            "sanity.dev",
        ])
        .env(REFUSED_LOG_ENV, refused_log.as_str())
        .output()
        .expect("`node` must be installed to run the Studio e2e suite");

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            served_line.as_str(),
            "core.sanity-cdn.com ECONNREFUSED ECONNREFUSED",
            "Design-System-Static.Sanity.IO. ECONNREFUSED ECONNREFUSED",
            "sanity.dev ECONNREFUSED ECONNREFUSED",
        ]
    );
    let logged = std::fs::read_to_string(&refused_log).unwrap();
    for host in [
        "core.sanity-cdn.com",
        "design-system-static.sanity.io",
        "sanity.dev",
    ] {
        assert!(logged.lines().any(|line| line == host), "{host}: {logged}");
    }
}

/// Runs `script` (an ES module) under the DNS shim in a fresh directory with
/// `hosts` as arguments; returns stdout lines and the refused-hosts log.
fn run_under_dns_shim(script: &str, hosts: &[&str]) -> (Vec<String>, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    let dns_shim = intercept::write_dns_shim(root).unwrap();
    let refused_log = root.join("refused.log");
    let output = Command::new("node")
        .arg("--import")
        .arg(dns_shim.as_str())
        .args(["--input-type=module", "-e", script, "--"])
        .args(hosts)
        .env(REFUSED_LOG_ENV, refused_log.as_str())
        .output()
        .expect("`node` must be installed to run the Studio e2e suite");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let logged = std::fs::read_to_string(&refused_log).unwrap_or_default();
    (stdout.lines().map(str::to_owned).collect(), logged)
}

/// Looks up each host through ESM named imports, which bind when the module
/// graph links, before any code of the DNS shim's importer runs.
const NAMED_IMPORTS: &str = r#"
import { lookup } from "node:dns";
import { lookup as lookupAsync } from "node:dns/promises";
const show = (error, address) => (error ? error.code : address);
for (const host of process.argv.slice(1)) {
  const callback = await new Promise((resolve) =>
    lookup(host, (error, address) => resolve(show(error, address))),
  );
  const promise = await lookupAsync(host).then(({ address }) => address, (error) => error.code);
  console.log(host, callback, promise);
}
"#;

#[test]
fn dns_shim_covers_esm_named_imports() {
    let served = served_host();
    let (lines, logged) = run_under_dns_shim(NAMED_IMPORTS, &[&served, "core.sanity-cdn.com"]);
    assert_eq!(
        lines,
        [
            format!("{served} 127.0.0.1 127.0.0.1"),
            "core.sanity-cdn.com ECONNREFUSED ECONNREFUSED".to_owned(),
        ]
    );
    assert_eq!(logged, "core.sanity-cdn.com\ncore.sanity-cdn.com\n");
}

/// Resolves each host with every resolve API that queries DNS directly (no
/// `getaddrinfo`): module functions, `dns.promises`, and both `Resolver`
/// classes. One line per host: `<host> <result of each API>`.
const RESOLVES: &str = r#"
import dns from "node:dns";
import { resolve4 } from "node:dns";
const code = (error) => error.code;
const callback = (fn, ...args) =>
  new Promise((done) => fn(...args, (error, value) => done(error ? code(error) : JSON.stringify(value))));
const promised = (promise) => promise.then((value) => JSON.stringify(value), code);
const resolver = new dns.Resolver();
const promiseResolver = new dns.promises.Resolver();
for (const host of process.argv.slice(1)) {
  const results = [
    await callback(dns.resolve, host),
    await callback(dns.resolve, host, "A"),
    await callback(resolve4, host),
    await callback(dns.resolve6, host),
    await callback(dns.resolveAny, host),
    await callback(resolver.resolve4.bind(resolver), host),
    await callback(resolver.resolveAny.bind(resolver), host),
    await promised(dns.promises.resolve(host)),
    await promised(dns.promises.resolve4(host)),
    await promised(dns.promises.resolve6(host)),
    await promised(dns.promises.resolveAny(host)),
    await promised(promiseResolver.resolve(host)),
    await promised(promiseResolver.resolve4(host)),
  ];
  console.log(host, results.join(" "));
}
"#;

#[test]
fn dns_shim_refuses_sanity_hosts_in_every_resolve_api() {
    let (lines, logged) = run_under_dns_shim(RESOLVES, &["core.sanity-cdn.com"]);
    let refused = vec!["ECONNREFUSED"; 13].join(" ");
    assert_eq!(lines, [format!("core.sanity-cdn.com {refused}")]);
    let count = logged
        .lines()
        .filter(|line| *line == "core.sanity-cdn.com")
        .count();
    assert_eq!(count, 13, "{logged}");
}

#[test]
fn dns_shim_resolves_served_hosts_to_loopback_in_every_resolve_api() {
    let served = served_host();
    let (lines, logged) = run_under_dns_shim(RESOLVES, &[&served]);
    let a = r#"["127.0.0.1"]"#;
    let any = r#"[{"type":"A","address":"127.0.0.1","ttl":0}]"#;
    let expected = [a, a, a, "ENODATA", any, a, any, a, a, "ENODATA", any, a, a].join(" ");
    assert_eq!(lines, [format!("{served} {expected}")]);
    assert_eq!(logged, "", "served hosts are not refusals");
}

/// Connects to the served host given as its argument on port 443 through every client the suite
/// uses (`http`, `https`, `fetch`/undici, an ESM named import of `https`), and
/// once on another port, which must stay untouched. Prints one line each:
/// `<client> <error code or status>`.
const CONNECTS: &str = r#"
import http from "node:http";
import https from "node:https";
import { request as esmRequest } from "node:https";
const host = process.argv[1];
const settle = (start) =>
  new Promise((done) => {
    const req = start();
    req.on("response", (res) => done(String(res.statusCode)));
    req.on("error", (error) => done(error.code ?? error.message));
    req.end();
  });
console.log("http", await settle(() => http.request({ host, port: 443, path: "/" })));
console.log("https", await settle(() => https.request({ host, path: "/", rejectUnauthorized: false })));
console.log("esm", await settle(() => esmRequest(`https://${host}/`, { rejectUnauthorized: false })));
console.log("fetch", await fetch(`https://${host}/`).then((r) => String(r.status), (e) => e.cause?.code ?? e.message));
console.log("other-port", await settle(() => http.request({ host, port: 1, path: "/" })));
"#;

#[test]
fn dns_shim_sends_port_443_of_served_hosts_to_the_proxy_port() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&accepted);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    let dns_shim = intercept::write_dns_shim(root).unwrap();
    let output = Command::new("node")
        .arg("--import")
        .arg(dns_shim.as_str())
        .args(["--input-type=module", "-e", CONNECTS, "--", &served_host()])
        .env(PROXY_PORT_ENV, port.to_string())
        .env_remove(REFUSED_LOG_ENV)
        .output()
        .expect("`node` must be installed to run the Studio e2e suite");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();

    // Four clients reached the proxy port; the connection to port 1 did not.
    assert_eq!(
        accepted.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "{stdout}"
    );
    assert!(stdout.contains("other-port ECONNREFUSED"), "{stdout}");
}

#[test]
fn dns_shim_fails_when_the_refused_log_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    let dns_shim = intercept::write_dns_shim(root).unwrap();
    let output = Command::new("node")
        .arg("--import")
        .arg(dns_shim.as_str())
        .args(["--input-type=module", "-e", "console.log('ran')"])
        .env(
            REFUSED_LOG_ENV,
            root.join("missing").join("refused.log").as_str(),
        )
        .output()
        .expect("`node` must be installed to run the Studio e2e suite");
    assert!(!output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("ran"));
}

#[test]
fn dns_shim_resolves_cdn_hosts_and_refuses_cdn_subdomains() {
    let cdn0 = intercept::INTERCEPT_CDN_HOSTS[0];
    let cdn1 = intercept::INTERCEPT_CDN_HOSTS[1];
    let sub0 = format!("sub.{cdn0}");
    let sub1 = format!("sub.{cdn1}");
    let (lines, logged) = run_under_dns_shim(LOOKUPS, &[cdn0, cdn1, &sub0, &sub1]);
    assert_eq!(
        lines,
        [
            format!("{cdn0} 127.0.0.1 127.0.0.1"),
            format!("{cdn1} 127.0.0.1 127.0.0.1"),
            format!("{sub0} ECONNREFUSED ECONNREFUSED"),
            format!("{sub1} ECONNREFUSED ECONNREFUSED"),
        ]
    );
    assert!(logged.lines().any(|line| line == sub0), "{logged}");
    assert!(logged.lines().any(|line| line == sub1), "{logged}");
    assert!(!logged.lines().any(|line| line == cdn0), "{logged}");
    assert!(!logged.lines().any(|line| line == cdn1), "{logged}");
}
