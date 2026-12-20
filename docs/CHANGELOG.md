# Liberty changelog

## Unreleased

Liberty is in pre-release. This entry describes the current development tree.

### License

- Liberty is now available under the [MIT license](../LICENSE). Bundled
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
