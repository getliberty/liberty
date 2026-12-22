# Liberty changelog

## Unreleased

Nothing yet.

## 0.1.0 (2026-12-22)

The first public release. Liberty is still early: any 0.x release may contain
breaking changes, which this changelog lists first.

### License

- Liberty is available under the [MIT license](../LICENSE). Bundled
  third-party code and fonts retain their own terms.

### Configuration and security

- Configuration uses `LIBERTY_*` environment variables across server, CLI and
  telemetry settings.
- Remote S3-compatible endpoints require HTTPS. Check the
  [bucket configuration](../deploy/README.md#blob-store-bucket) before deploying.

### Console and operations

- Inspect GROQ results, timing, SQL pushdown and parameterized plans in the Console.
  Fork a dataset at its current state or at a retained point in its history.
- Review project storage and compare [API usage](../deploy/compose/metrics.md#project-usage)
  across periods with Prometheus. Instance diagnostics have a separate Runtime page.
- Instance administrators can edit display names and invite other administrators.
  [Optional SMTP delivery](../deploy/README.md#administrator-invitations-and-operational-email)
  supports invitations and operational notices.
- The [backup job](../deploy/README.md#backup-and-restore) supports encrypted snapshots
  in a separate S3 repository. Operators control scheduling, write suspension and recovery.

### Queries

- [`liberty index create`](performance.md#index-the-attributes-you-query) builds
  indexes for the attributes your queries filter and sort by, and for
  `references()`, without blocking reads or writes. Restart servers to use them.
- `order(...)[a...b]` no longer sorts the whole result for a small first page,
  and references read inside sorted, filtered or counted maps are fetched in batches.
- `score()` and `diff` selectors now count the values they build against the
  query limits, so a query near a limit may be refused where it was not before.

### Fixes

- A scheduled release that cannot run no longer holds up the others, and one that
  keeps failing ends with an error on the release.
- A slow webhook receiver no longer delays other webhooks. A webhook message that
  cannot be read fails alone.
- The live mirror reconnects after a cut transaction, a source error or a database
  outage instead of requiring a new baseline. Listeners reset after a rebaseline.
- Pending OIDC sign-ins no longer push each other out. When too many are pending,
  new ones are refused until some finish or expire.
- The Console keeps the last loaded data on screen when a refresh fails, and says so.

### Local development

- Try the [seeded Console demo](../deploy/dev/demo.md) with `cargo xtask dev --demo`.
  Check prerequisites with `cargo xtask doctor` or `cargo xtask doctor --json`.
- Use `cargo xtask verify --failed` to [replay unexpected cases](verification.md#replay-a-compatibility-case)
  from the previous report.
