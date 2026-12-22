<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/banner-dark.svg">
  <img width="100%" alt="Liberty" src=".github/readme/banner-light.svg">
</picture>

# Keep Sanity Studio. Own your backend.

Liberty is a self-hosted Content Lake built in Rust on PostgreSQL 18.
Keep using Sanity Studio and `@sanity/client` while running the API, database
and object storage on your own infrastructure.

Choose where you store documents, assets and backups. Separate staging and
production without per-dataset fees. Liberty charges no bandwidth fees.
Your provider’s compute, storage and network rates still apply.

[Website](https://getliberty.io) · [Docs](https://getliberty.io/docs) · [Try it](#try-it-locally) · [Console](apps/console/README.md) · [Benchmarks](docs/benchmarks.md) · [Deploy](deploy/compose/README.md) · [Architecture](ARCHITECTURE.md) · [Changelog](docs/CHANGELOG.md) · [Contributing](.github/CONTRIBUTING.md)

**Early release (0.x).** Tested against Sanity’s unmodified upstream suites. Check the
operations your application relies on before moving production data. For
upgrades and rollback, see the [upgrade guide](deploy/UPGRADING.md).

![GROQ playground showing query results and the SQL executed by PostgreSQL](.github/readme/playground.png)

## Try it locally

You need Docker with Compose v2. There is nothing to clone:

```sh
curl -fsSL https://raw.githubusercontent.com/getliberty/liberty/main/compose.yaml | docker compose -f - up -d --wait
```

This starts Liberty and PostgreSQL 18 with three sample posts. [Open the posts query](http://demo.localhost:7350/v2025-02-19/data/query/production?query=*%5B_type%20%3D%3D%20%22post%22%5D%7Btitle%7D)
in your browser. Only your own computer can reach it. The [demo guide](deploy/quickstart/README.md)
shows how to connect Studio, and `docker compose -p liberty-demo down` stops it.

## Run it on a server

One Compose file runs Liberty in production, and all it needs is a hostname and a password.
The [Docker guide](deploy/compose/README.md) has the steps for

- [your own server](deploy/compose/README.md#your-own-server), with automatic HTTPS;
- [a proxy you already run](deploy/compose/README.md#your-own-proxy);
- [Coolify](deploy/compose/README.md#coolify);
- [a managed PostgreSQL](deploy/compose/managed-postgres.md).

It also covers [S3 storage](deploy/compose/README.md#store-uploads-in-s3),
[metrics](deploy/compose/README.md#metrics), [backups](deploy/compose/README.md#back-up-and-restore)
and [upgrades](deploy/compose/README.md#upgrade).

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

`cargo xtask verify` checks Liberty against Sanity’s upstream suites.
[Supported scope](docs/compatibility.md) covers the workflows listed in the
guide. Full upstream includes every case. Image URL and integration exclusions
still run as expected failures.

| Suite | Supported scope | Full upstream | Coverage notes | Runs in |
| --- | --- | --- | --- | --- |
| `sanity-io/groq-test-suite` | **10,578 / 10,578 (100%)** | [10,578 / 10,578](conformance/coverage/groq-suite.snap) | No exclusions | CI & local |
| `sanity-io/sanity` (Studio E2E) | **139 / 139 (100%)** | [139 / 165](conformance/coverage/studio-e2e.snap) | 26 skipped per upstream annotations | Local |
| `sanity-io/image-url` | **48 / 48 (100%)** | [48 / 55](conformance/coverage/image-url.snap) | [4 Media Library, 1 Canvas](conformance/expectations/image-url.toml), 2 URLs [rejected by Sanity’s CDN](conformance/fixtures/oracle/cdn-focal-point.json) | CI & local |
| `sanity-io/client` (integration) | **17 / 17 (100%)** | [17 / 20](conformance/coverage/client-integration.snap) | [2 Media Library, 1 Agent Actions prompt](conformance/expectations/client-integration.toml) | Local |
| `sanity-io/client` (unit) | — | [434 / 744](conformance/coverage/client-unit.snap) | [256 deferred, 54 mock/API differences](docs/compatibility.md#client-unit-tests) | CI & local |

## Benchmarks

Measured on an Apple M1 Pro (PostgreSQL 18 local, Rust `1.100.1`, Node `v26.15.1`)
with canonical JSON SHA-256 output parity verified on every cross-engine query.
See [docs/benchmarks.md](docs/benchmarks.md) for all 4 tables, trade-offs (including
where Sanity’s inverted indexes win on arbitrary JSON fields) and reproduction
commands.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/benchmarks-dark.svg">
  <img width="100%" alt="In-memory GROQ queries over 10,000 documents. Liberty and groq-js times are shown on a logarithmic scale. See the benchmark tables for the full results." src=".github/readme/benchmarks-light.svg">
</picture>

| Workload | Liberty | Reference | Notes |
| --- | --- | --- | --- |
| GROQ `filter` (10k docs) | **1.32 ms** | 29.41 ms (`groq-js@2.0.4`) | **22.3×** · SHA-256 match |
| GROQ `join` (5k posts → author) | **3.14 ms** | 2,195 ms (`groq-js@2.0.4`) | **699×** · hash join vs. O(N²) |
| Live `point_lookup` (2k docs, PG18) | **5.6 ms** HTTP (3.0 ms srv) | 40.1 ms HTTP (3.0 ms srv) | Server tied; colocated RTT |
| Live `patch` (`visibility=sync`) | **6.3 ms** p50 | 1,029 ms p50 (hosted Sanity) | PG18 ACID commit vs. global index |
| `keyed10k` 51-op patch (keep orig.) | **6.79 µs** (`liberty-value`) | 2.74 ms (`serde_json`) | **404×** · structural sharing |

## Operate it

Queries that filter or sort on your own fields can each get an index, for
example `liberty index create slug.current`. The
[performance guide](docs/performance.md#index-the-attributes-you-query) explains how to choose them.

- [Connect a local Studio](deploy/README.md#sign-in-to-studio-locally)
- [Deploy the Console](apps/console/README.md#serve-a-deployment)
- [Deployment reference](deploy/README.md)
- [Contributor setup](.github/CONTRIBUTING.md#contributor-setup)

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

Liberty is an independent project. It is not affiliated with, endorsed by or
sponsored by Sanity. Sanity and other names belong to their owners and are used
only to describe compatibility.

[MIT](LICENSE) · [Third-party notices](docs/third-party-notices.md)
