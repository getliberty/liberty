//! The Node `--import` DNS shim: resolves the intercepted API domains
//! ([`INTERCEPT_SUFFIXES`]) and exact asset CDN hosts ([`INTERCEPT_CDN_HOSTS`])
//! to loopback so unmodified Node clients (e.g. the e2e helpers'
//! `@sanity/client`) reach the proxy, and refuses every other Sanity-owned
//! host without touching the network. Every other lookup is untouched.
//!
//! [`PREVIEW_HOST`](crate::intercept::PREVIEW_HOST) is browser-only (resolved
//! to the proxy by Chromium's `--host-resolver-rules`) and is intentionally
//! not intercepted by `dns-shim.mjs`.

use camino::{Utf8Path, Utf8PathBuf};

use super::file::{js_literal, write_generated};
use crate::intercept::hosts::{INTERCEPT_CDN_HOSTS, INTERCEPT_SUFFIXES, SANITY_OWNED_SUFFIXES};

/// File name of the DNS shim inside the intercept directory.
const DNS_SHIM_FILE: &str = "dns-shim.mjs";

/// Environment variable naming a file the DNS shim appends each refused host
/// name to (one per line); unset means refusals are not recorded.
pub const REFUSED_LOG_ENV: &str = "LIBERTY_INTERCEPT_REFUSED_LOG";

/// Environment variable with the port the reverse proxy listens on; unset
/// means 443. Connections to intercepted hosts on port 443 go there.
pub const PROXY_PORT_ENV: &str = "LIBERTY_INTERCEPT_PROXY_PORT";

/// Placeholders in [`TEMPLATE`]: JSON arrays of the served suffixes, exact
/// intercepted hosts (asset CDN), Sanity-owned suffixes, and the JSON strings
/// of the refused-log and proxy-port variable names.
const SUFFIXES: &str = "__SUFFIXES__";
const EXACT_HOSTS: &str = "__EXACT_HOSTS__";
const OWNED: &str = "__OWNED__";
const REFUSED_LOG: &str = "__REFUSED_LOG__";
const PROXY_PORT: &str = "__PROXY_PORT__";

/// Patches `dns.lookup` (callback form, including `options.all`),
/// `dns.promises.lookup`, and the direct DNS queries `resolve`, `resolve4`,
/// `resolve6` and `resolveAny` on `dns`, `dns.promises` and both `Resolver`
/// classes. It routes the whole intercepted domain, at any depth, to the
/// proxy (an A answer of `127.0.0.1`, no AAAA): names the proxy cannot
/// serve then fail there, visibly and logged. Any other Sanity-owned host fails
/// with `ECONNREFUSED` (fail closed: no packet leaves the machine) and is
/// recorded; `HostPolicy` decides afterwards whether the refusal was
/// expected. Symbol-keyed properties (Node's promisify metadata) are carried
/// over to the patched `lookup`.
///
/// `net.Socket.prototype.connect` (under `net.connect`, `tls.connect`, `http`,
/// `https` and undici's `fetch`) rewrites port 443 of a connection to an
/// intercepted host to the proxy port from [`PROXY_PORT_ENV`], so the proxy
/// need not listen on 443; nothing else about any connection changes.
///
/// When the refused-hosts log is set but cannot be written, the DNS shim fails
/// at import (the Node process does not start) or the refused request fails
/// with that error: a refusal is never silently left unrecorded. Finally
/// `syncBuiltinESMExports` updates the named ESM exports of `node:dns` and
/// `node:dns/promises`, so `import { lookup } from "node:dns"` is patched too.
const TEMPLATE: &str = r#"// Resolves the hosts the Liberty interception harness intercepts to loopback, refuses every
// other Sanity-owned host, and leaves all other lookups to Node's resolver.
import dns from "node:dns";
import fs from "node:fs";
import net from "node:net";
import { syncBuiltinESMExports } from "node:module";

const SUFFIXES = __SUFFIXES__;
const EXACT_HOSTS = __EXACT_HOSTS__;
const OWNED = __OWNED__;
const REFUSED_LOG = process.env[__REFUSED_LOG__];
const PROXY_PORT = Number(process.env[__PROXY_PORT__] ?? 443);
if (!Number.isInteger(PROXY_PORT) || PROXY_PORT < 1 || PROXY_PORT > 65535) {
  throw new Error(`Liberty intercept proxy: ${__PROXY_PORT__} is not a port: ${process.env[__PROXY_PORT__]}`);
}
if (REFUSED_LOG) {
  // Fails the import (and so the process) when the log cannot be written.
  fs.appendFileSync(REFUSED_LOG, "");
}
const LOOPBACK = Object.freeze({ address: "127.0.0.1", family: 4 });

function normalized(hostname) {
  return hostname.toLowerCase().replace(/\.$/, "");
}

function within(host, suffixes) {
  return suffixes.some((suffix) => host === suffix || host.endsWith(`.${suffix}`));
}

function isIntercepted(host) {
  return within(host, SUFFIXES) || EXACT_HOSTS.includes(host);
}

function intercepted(hostname) {
  return typeof hostname === "string" && isIntercepted(normalized(hostname));
}

function refused(hostname) {
  if (typeof hostname !== "string") return false;
  const host = normalized(hostname);
  return within(host, OWNED) && !isIntercepted(host);
}

function refusal(hostname) {
  if (REFUSED_LOG) {
    // Throws when the log cannot be written: the request fails with that error.
    fs.appendFileSync(REFUSED_LOG, `${normalized(hostname)}\n`);
  }
  const error = new Error(`connect ECONNREFUSED ${hostname} (refused by the Liberty interception harness)`);
  error.code = "ECONNREFUSED";
  error.errno = -61;
  error.syscall = "getaddrinfo";
  error.hostname = hostname;
  return error;
}

function wantsAll(options) {
  return typeof options === "object" && options !== null && options.all === true;
}

const lookup = dns.lookup;
function interceptedLookup(hostname, options, callback) {
  const done = typeof options === "function" ? options : callback;
  if (typeof done === "function" && refused(hostname)) {
    const error = refusal(hostname);
    process.nextTick(() => done(error));
    return;
  }
  if (!intercepted(hostname) || typeof done !== "function") {
    return Reflect.apply(lookup, this, arguments);
  }
  const all = wantsAll(options);
  process.nextTick(() =>
    all ? done(null, [{ ...LOOPBACK }]) : done(null, LOOPBACK.address, LOOPBACK.family),
  );
}
for (const key of Object.getOwnPropertySymbols(lookup)) {
  Object.defineProperty(interceptedLookup, key, Object.getOwnPropertyDescriptor(lookup, key));
}
dns.lookup = interceptedLookup;

const promisesLookup = dns.promises.lookup;
dns.promises.lookup = async function interceptedPromisesLookup(hostname, options) {
  if (refused(hostname)) {
    throw refusal(hostname);
  }
  if (!intercepted(hostname)) {
    return Reflect.apply(promisesLookup, this, arguments);
  }
  return wantsAll(options) ? [{ ...LOOPBACK }] : { ...LOOPBACK };
};

// Direct DNS queries (no getaddrinfo). The record type each method asks for;
// `resolve` takes it as its second argument (default "A").
const RESOLVE_TYPES = { resolve: "A", resolve4: "A", resolve6: "AAAA", resolveAny: "ANY" };

function noData(hostname) {
  const error = new Error(`queryAaaa ENODATA ${hostname} (only A records are served by the Liberty interception harness)`);
  error.code = "ENODATA";
  error.hostname = hostname;
  return error;
}

// `null` for a name the interception harness leaves alone; otherwise `{ error }` or `{ value }`.
function resolveAnswer(method, args) {
  const hostname = args[0];
  if (refused(hostname)) return { error: refusal(hostname) };
  if (!intercepted(hostname)) return null;
  const type = method === "resolve" && typeof args[1] === "string" ? args[1] : RESOLVE_TYPES[method];
  const ttl = typeof args[1] === "object" && args[1] !== null && args[1].ttl === true;
  switch (type.toUpperCase()) {
    case "A":
      return { value: [ttl ? { address: LOOPBACK.address, ttl: 0 } : LOOPBACK.address] };
    case "ANY":
      return { value: [{ type: "A", address: LOOPBACK.address, ttl: 0 }] };
    default:
      return { error: noData(hostname) };
  }
}

function patchCallbackResolve(target, method) {
  const original = target[method];
  if (typeof original !== "function") return;
  target[method] = function interceptedResolve(...args) {
    const done = args[args.length - 1];
    const answer = typeof done === "function" ? resolveAnswer(method, args) : null;
    if (answer === null) return Reflect.apply(original, this, args);
    process.nextTick(() => (answer.error ? done(answer.error) : done(null, answer.value)));
    return undefined;
  };
}

function patchPromiseResolve(target, method) {
  const original = target[method];
  if (typeof original !== "function") return;
  target[method] = async function interceptedPromisesResolve(...args) {
    const answer = resolveAnswer(method, args);
    if (answer === null) return Reflect.apply(original, this, args);
    if (answer.error) throw answer.error;
    return answer.value;
  };
}

for (const method of Object.keys(RESOLVE_TYPES)) {
  patchCallbackResolve(dns, method);
  patchCallbackResolve(dns.Resolver.prototype, method);
  patchPromiseResolve(dns.promises, method);
  patchPromiseResolve(dns.promises.Resolver.prototype, method);
}

// Port 443 of an intercepted host goes to the proxy port. Node passes either
// an internal normalized array `[options, callback]`, an options object, or
// `(port, host, ...)` to Socket#connect.
function rewritten(options) {
  if (PROXY_PORT === 443 || typeof options !== "object" || options === null) return null;
  if (!intercepted(options.host) || Number(options.port) !== 443) return null;
  return { ...options, port: PROXY_PORT };
}
const socketConnect = net.Socket.prototype.connect;
net.Socket.prototype.connect = function interceptedConnect(...args) {
  const [first, second] = args;
  if (Array.isArray(first)) {
    const options = rewritten(first[0]);
    if (options !== null) first[0] = options;
  } else if (typeof first === "object" && first !== null) {
    const options = rewritten(first);
    if (options !== null) args[0] = options;
  } else if (
    PROXY_PORT !== 443 &&
    Number(first) === 443 &&
    typeof second === "string" &&
    intercepted(second)
  ) {
    args[0] = PROXY_PORT;
  }
  return Reflect.apply(socketConnect, this, args);
};

// Named ESM imports of node:dns and node:dns/promises bind to snapshots of the
// exports; refresh them so they see the patched functions.
syncBuiltinESMExports();
"#;

/// Writes the DNS shim to `dir/dns-shim.mjs`.
pub fn write_dns_shim(dir: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    let body = TEMPLATE
        .replace(SUFFIXES, &js_literal(INTERCEPT_SUFFIXES)?)
        .replace(EXACT_HOSTS, &js_literal(INTERCEPT_CDN_HOSTS)?)
        .replace(OWNED, &js_literal(SANITY_OWNED_SUFFIXES)?)
        .replace(REFUSED_LOG, &js_literal(REFUSED_LOG_ENV)?)
        .replace(PROXY_PORT, &js_literal(PROXY_PORT_ENV)?);
    write_generated(dir.join(DNS_SHIM_FILE), &body)
}

/// The `NODE_OPTIONS` value that loads the DNS shim at `path`.
pub fn node_options(path: &Utf8Path) -> anyhow::Result<String> {
    Ok(format!("--import {}", js_literal(path.as_str())?))
}
