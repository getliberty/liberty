# Liberty

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logos/mark-reverse.svg">
  <img align="right" width="100" alt="" src="docs/brand/logos/mark-color.svg">
</picture>

Liberty is a self-hosted Content Lake built in Rust on PostgreSQL 18.
Keep using Sanity Studio and `@sanity/client` while running the API, database
and object storage on your own infrastructure.

[Console](apps/console/README.md) · [Benchmarks](docs/benchmarks.md) · [Deployment](deploy/README.md) · [Architecture](ARCHITECTURE.md) · [Changelog](docs/CHANGELOG.md) · [Contributing](.github/CONTRIBUTING.md)

**Pre-release.** Tested against Sanity’s unmodified upstream suites. Check the
operations your application relies on before moving production data. For
upgrades and rollback, see the [upgrade guide](deploy/UPGRADING.md).

![GROQ playground showing query results and the SQL executed by PostgreSQL](.github/readme/playground.png)

## What you can do

- **GROQ & SQL pushdown:** Edit documents in Studio and query them with GROQ.
  Inspect SQL pushdown, timing and parameterized plans in the Console.
- **Real-time & collaboration:** Stream `/data/listen` updates with resumable
  cursors, Studio live presence WebSockets, Comments v2, releases and variants.
- **Dataset forking & Shadow Mode:** Fork a dataset at HEAD or a retained
  history timestamp, or continuously mirror a hosted Sanity dataset before
  cutting over.
- **Built-in image CDN & GraphQL:** Serve WebP/AVIF/JPEG/PNG transforms with
  bounded decode memory, BlurHash/ThumbHash metadata, edge cache tags and
  deployed GraphQL APIs.
- **Operations & MCP:** Manage organizations, projects, RBAC roles, API tokens,
  webhooks, encrypted S3 backups, Prometheus usage metrics and OAuth-protected
  Content MCP tools from a single Rust binary (`#![forbid(unsafe_code)]`).

## Upstream compatibility

Liberty runs Sanity’s unmodified upstream suites via `cargo xtask verify`
with committed coverage snapshots under
[`conformance/coverage/`](conformance/coverage/):

| Upstream suite | Passing | Where it runs | Snapshot |
| --- | --- | --- | --- |
| `sanity-io/groq-test-suite` | **10,578 / 10,578** (100%) | CI & local | [groq-suite.snap](conformance/coverage/groq-suite.snap) |
| `sanity-io/sanity` (`studio-e2e`) | **139 / 139** runnable (26 skipped upstream) | Local | [studio-e2e.snap](conformance/coverage/studio-e2e.snap) |
| `sanity-io/image-url` | **48 / 55** (87.3%) | CI & local | [image-url.snap](conformance/coverage/image-url.snap) |
| `sanity-io/client` (integration) | **17 / 20** (85.0%) | Local | [client-integration.snap](conformance/coverage/client-integration.snap) |
| `sanity-io/client` (unit) | **434 / 744** (remaining gaps categorized) | CI & local | [client-unit.snap](conformance/coverage/client-unit.snap) |

## Benchmarks

Measured on an Apple M1 Pro (PostgreSQL 18 local, Rust `1.100.1`, Node `v26.15.1`)
with canonical JSON SHA-256 output parity verified on every cross-engine query.
See [docs/benchmarks.md](docs/benchmarks.md) for all 4 tables, trade-offs (including
where Sanity’s inverted indexes win on arbitrary JSON fields) and reproduction
commands.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/benchmarks-dark.svg">
  <img alt="Liberty benchmark highlights comparing GROQ engine vs groq-js, live PostgreSQL 18 API vs hosted Sanity Content Lake, and document patching vs serde_json" src=".github/readme/benchmarks-light.svg">
</picture>

| Workload | Liberty | Reference | Notes |
| --- | --- | --- | --- |
| GROQ `filter` (10k docs) | **1.32 ms** | 29.41 ms (`groq-js@2.0.4`) | **22.3×** · SHA-256 match |
| GROQ `join` (5k posts → author) | **3.14 ms** | 2,195 ms (`groq-js@2.0.4`) | **699×** · hash join vs. O(N²) |
| Live `point_lookup` (2k docs, PG18) | **5.6 ms** HTTP (3.0 ms srv) | 40.1 ms HTTP (3.0 ms srv) | Server tied; colocated RTT |
| Live `patch` (`visibility=sync`) | **6.3 ms** p50 | 1,029 ms p50 (hosted Sanity) | PG18 ACID commit vs. global index |
| `keyed10k` 51-op patch (keep orig.) | **6.79 µs** (`liberty-value`) | 2.74 ms (`serde_json`) | **404×** · structural sharing |

## Try it locally

Install the [pinned Rust toolchain](rust-toolchain.toml), Docker with Compose,
[`mkcert`](https://github.com/FiloSottile/mkcert) (run `mkcert -install` once
for local HTTPS), Node.js and pnpm. On Linux `x86_64`, also install `nasm`,
`pkg-config` and `build-essential`.

**Fastest way to explore the API + Console** (skips cloning upstream Studio and
Playwright):

```sh
cargo xtask setup --services
cargo xtask dev --console
```

**Full Studio + upstream test-suite setup** (clones pinned Studio, `@sanity/client`
and Playwright):

```sh
cargo xtask setup
cargo xtask dev
```

Open the Studio URL printed by `cargo xtask dev` and choose **Liberty dev login**.
Ctrl+C stops Studio and the API server.

| Goal | Command |
| --- | --- |
| Open the [Console](apps/console/README.md#run-locally) with live reload | `cargo xtask dev --console` |
| Try an optimized server and a built Studio | `cargo xtask dev --release` |
| Run verification (needs `cargo-nextest`, `cargo-deny`, `cargo-shear`, `typos`) | `cargo xtask verify` |
| Print local environment variables, including credentials | `cargo xtask env` |

The Console development command uses a separate temporary database. It prints
an HTTPS URL and the path to a private login file. Sign in, open a project and
run this read-only query in the [GROQ playground](apps/console/README.md#run-and-inspect-groq).

```groq
{
  "posts": count(*[_type == "post"]),
  "recent": *[_type == "post"] | order(_createdAt desc)[0...3]{title}
}
```

An empty dataset returns `{"posts": 0, "recent": []}`. Expand **SQL pushdown**
to see which operations ran in PostgreSQL.

The [development configuration](deploy/dev/devenv.toml) defines ports and seed data.
Set `LIBERTY_STUDIO_PORT` to change the Studio port. **`cargo xtask dev --fresh`
deletes the development database** before reseeding it.

## Run a persistent instance

Start with the [Compose guide](deploy/compose/README.md). For individual services,
use `liberty migrate`, `liberty seed --project <id> --dataset <name> --documents <file.ndjson>`
and `liberty serve`. See `liberty serve --help` for options.

- [Connect a local Studio](deploy/README.md#sign-in-to-studio-locally)
- [Deploy the Console](apps/console/README.md#serve-a-deployment)
- [Configure telemetry history](deploy/compose/metrics.md)

## Get involved

For setup help, start with the [support guide](.github/SUPPORT.md).

Found a query that behaves differently? A minimal document and the query that
reproduces it make a good bug report. The [contributor guide](.github/CONTRIBUTING.md)
covers setup, tests and pull requests. Please follow the
[code of conduct](.github/CODE_OF_CONDUCT.md).

**Report suspected vulnerabilities privately** using the
[security policy](.github/SECURITY.md). Keep credentials and production data
out of public issues.

## License

[MIT](LICENSE) · [Third-party notices](docs/third-party-notices.md) · [Brand assets](docs/brand/README.md)
