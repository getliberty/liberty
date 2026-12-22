# Liberty changelog

Liberty follows [semantic versioning](https://semver.org). Before 1.0, a new
minor version may contain breaking changes. Each entry lists those first.

## Unreleased

## 0.1.1 (2026-12-22)

- Run Liberty [without cloning the repository](../deploy/compose/README.md): one Compose file for a
  server, with optional automatic HTTPS and metrics, and a template for Coolify. Uploads can stay in
  a Docker volume, so an S3 bucket is now optional.
- The image contains the [Console](../deploy/compose/README.md#create-your-first-project), so you can
  manage projects, members, tokens and CORS origins in the browser without building it. `liberty console`
  serves the app and its API on one address.
- Create the first administrator from the environment with `LIBERTY_ADMIN_EMAIL` and
  `LIBERTY_ADMIN_PASSWORD`.
- `liberty console` and `liberty mcp` can listen beyond loopback when `--trusted-proxies` names the proxy
  in front of them.
- The local demo starts from the released image. Its Compose project is now called `liberty-demo`.

## 0.1.0 (2026-12-22)

The first public release: one server binary and a Docker image for Linux amd64
and arm64, backed by PostgreSQL 18. The [compatibility guide](compatibility.md)
lists what is covered and what is not. Check the operations your application
relies on before you move production data.

### Content API

- Works with Sanity Studio and `@sanity/client`: GROQ queries, mutations,
  listeners, drafts, releases and variants, comments and presence.
- Passes all 10,578 cases of Sanity's public GROQ test suite. Filters, sorting
  and references run in PostgreSQL where possible.
- [`liberty index create`](performance.md#index-the-attributes-you-query) adds
  an index for the fields your queries filter and sort by, without blocking
  reads or writes.
- Assets with image transforms to WebP, AVIF, JPEG and PNG, stored on disk or in
  an [S3-compatible bucket](../deploy/README.md#blob-store-bucket).
- Deployed GraphQL APIs, webhooks and [MCP servers](../deploy/README.md#remote-mcp).

### Moving from Sanity

- [Import a dataset](../deploy/README.md#migrating-from-sanity), or
  [mirror a hosted one](../deploy/README.md#run-a-live-continuous-mirror-shadow-mode-daemon)
  until you are ready to switch.
- [Fork a dataset](../deploy/README.md#fork-a-dataset-instant-head-or-time-travel)
  as it is now or at an earlier point in its history.

### Console and operations

- The [Console](../apps/console/README.md) manages projects, datasets, members,
  roles, tokens and webhooks, and shows the SQL and timing behind a GROQ query.
  It is built from source and is not part of the Docker image.
- Sign in with a password or an [OpenID Connect provider](../deploy/README.md#sign-in-to-studio-with-a-linked-identity).
- [Encrypted backups](../deploy/README.md#backup-and-restore) to a separate S3
  bucket, and [OpenTelemetry export](../deploy/README.md#export-traces-metrics-and-logs)
  for traces, metrics and logs.
