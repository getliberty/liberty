# Architecture

Liberty serves a versioned HTTP API backed by PostgreSQL and an object store.
The [server](crates/liberty-server/src/main.rs) assembles the services. A
separate Console listener exposes management operations to the
[web application](apps/console/README.md).

## How a request moves through the system

A request to `<projectId>.<host>/v<apiVersion>/…` enters
[`liberty-api`](crates/liberty-api/src/lib.rs). The router resolves the host,
API version and dataset. Authentication establishes who is calling. Each
operation checks access to its target before reading or writing data.

| Operation | Execution |
| --- | --- |
| Query or fetch | The store reads documents at a consistent log position. PostgreSQL can narrow the candidates. The GROQ evaluator determines the result. |
| Mutate or perform a document action | The mutation engine plans the changes. The store commits documents and their transaction log entry atomically. Sequencing establishes the order readers observe. |
| Listen | A dataset log reader matches changes against subscription filters. Subscribers receive ordered events and can resume from the log after a disconnect. |
| Upload or retrieve an asset | The asset service coordinates the dataset’s asset documents with bytes in object storage. The image engine plans transforms and enforces resource limits. |
| Manage a project | The command catalog defines the operation, target, permissions and input schema. The CLI, HTTP and MCP adapters use that catalog. |

A SQL prefilter may include extra candidates. Excluding a document that
would match in GROQ changes the result. When changing pushdown, compare the
same query and documents with the in-memory evaluator, including missing
values, ordering and slices.

## Code map

Each library describes its entry points in `src/lib.rs`. Start with the
crate responsible for the behavior you want to change.

| Crate | Responsibility |
| --- | --- |
| [liberty-core](crates/liberty-core/src/lib.rs) | Shared identifiers, scopes, version policy, resource limits and telemetry definitions |
| [liberty-value](crates/liberty-value/src/lib.rs) | Document values, JSON parsing and serialization, structural sharing during edits |
| [liberty-wire](crates/liberty-wire/src/lib.rs) | Request, response, event and error representations |
| [liberty-groq](crates/liberty-groq/src/lib.rs) | Parsing, evaluation and the document source interface |
| [liberty-mutate](crates/liberty-mutate/src/lib.rs) | Patches, transaction planning, releases and variants |
| [liberty-mendoza](crates/liberty-mendoza/src/lib.rs) | Encoding and applying document diffs |
| [liberty-store](crates/liberty-store/src/lib.rs) | PostgreSQL migrations, catalog, queries, transactions, sequencing and history |
| [liberty-listen](crates/liberty-listen/src/lib.rs) | Log consumption, filter matching, bounded subscriber queues and resume |
| [liberty-auth](crates/liberty-auth/src/lib.rs) | Credentials, sessions, identity and access grants |
| [liberty-image](crates/liberty-image/src/lib.rs) | Image metadata, transform planning, decoding and encoding |
| [liberty-assets](crates/liberty-assets/src/lib.rs) | Object storage, upload and download, derivative caching and garbage collection |
| [liberty-import](crates/liberty-import/src/lib.rs) | Bounded archive reads, document and asset import, checkpoints and resume |
| [liberty-graphql](crates/liberty-graphql/src/lib.rs) | GraphQL schemas and operation translation |
| [liberty-manage](crates/liberty-manage/src/lib.rs) | Management commands, authorization, validation and auditing |
| [liberty-mcp](crates/liberty-mcp/src/lib.rs) | Model Context Protocol tools and transport |
| [liberty-api](crates/liberty-api/src/lib.rs) | HTTP routing, request limits, response mapping and connection handling |
| [liberty-otel](crates/liberty-otel/src/lib.rs) | OpenTelemetry adapters and trace propagation |
| [liberty-server](crates/liberty-server/src/main.rs) | CLI, configuration, service startup, background workers and shutdown |
| [liberty-testkit](crates/liberty-testkit/src/lib.rs) | Shared test servers and HTTP clients |
| [liberty-fuzz](fuzz/Cargo.toml) | Fuzz targets for parsers, codecs and request handling |
| [xtask](xtask/src/lib.rs) | Local development services, schema generation and verification |

The [workspace manifest](Cargo.toml) defines allowed dependencies in
`workspace.metadata.liberty.allowed-deps`. Each member manifest lists
the dependencies it actually uses. Run `cargo xtask tidy` to check the
boundaries. The [verification guide](docs/verification.md) covers
focused tests, compatibility suites and the full check.

## Reviewing changes

- Keep API version differences in shared policy. Convert domain failures to
  public errors at the HTTP boundary.
- Review transaction boundaries, access checks and cache invalidation
  together. Test that a request cannot read another project's data and
  that access changes reach long-lived subscriptions.
- Keep queues and in-memory work bounded. Test slow consumers, partial
  writes and cancellation. See the [performance guide](docs/performance.md).
- Add metrics to the shared instrument catalog. Use the existing recorder
  and approved attributes so telemetry stays consistent across API nodes.
