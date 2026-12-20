# Upgrading Liberty

Read the [changelog](../docs/CHANGELOG.md) for the target build. During pre-release,
record the exact source commit or image digest for both builds. Build the
[Console](README.md#admin-console) from the same commit as the server. Keep the
bundle, configuration and key material for each build.

| Current installation | Upgrade path |
| --- | --- |
| Liberty with a compatible migration history | [Rehearse and apply forward migrations](#apply-forward-migrations) |
| Unknown build or changed migration checksums | Stop and identify the original build before touching storage. |

## Identifying the build

The [release workflow](../.github/workflows/release.yml) publishes a Linux image
for amd64 and arm64 to GHCR only on a matching version tag after CI passes.
Manual workflow runs are rehearsals. Pin the published digest when deploying.
If you use native binaries, keep the matching checksums and notices with them.
Workflow artifacts expire, so retain a copy of the previous build before upgrading.

## Apply forward migrations

1. **Rehearse on an isolated copy.** Restore the [database and bucket together](README.md#backup-and-restore).
   Verify the restore under the old build, then repeat the steps below with the target build.
   Block outbound deliveries during rehearsal. Measure downtime, database locks, disk space
   and WAL growth. Check the [Compose upgrade notes](compose/README.md#verify-and-upgrade)
   for migrations that block writes.
2. **Freeze writes.** Close ingress and drain all API and Console instances, importers,
   scheduled jobs and other writers. Background workers can still write when the proxy is
   closed. Take a final verified recovery set and record its cutoff time. Keep it separate
   from the rehearsal copy.
3. **Migrate once.** Confirm the destination selected by `LIBERTY_DATABASE_URL`.
   Run `liberty migrate` with the target binary or use the Compose migration service.
   Keep the old processes stopped. If migration fails, save the error and keep traffic closed.
   Earlier migrations may already have committed. Resolve transient lock contention before
   retrying with the same build. Never edit the migration ledger to bypass a mismatch.
4. **Verify before reopening.** Start the target API and matching Console behind closed
   ingress. The server checks the applied migrations and their checksums at startup.
   A successful `/health` probe establishes liveness only. Run the
   [verification checks](compose/README.md#verify-and-upgrade) against an isolated test
   project and confirm private reads, asset hashes, live updates and Console access.
5. Reopen traffic and resume jobs once the checks pass. Record when writes resumed.
   Monitor request errors, webhook deliveries and the first scheduled backup.

## Rollback

**Stop writes before switching back.** Record any changes accepted since the cutoff,
including uploaded objects and external webhook deliveries. Restoring an earlier copy
will omit later writes. Preserve the failed deployment and reconcile those changes
before reopening traffic.

- **Separate deployment:** Switch clients and routing back to the intact old installation
  with its original credentials, configuration and keys.
- **Forward migrations:** Restore the pre-upgrade recovery set into an empty database and
  bucket. Start the previous build with its matching Console and keys against that restore.
  An older binary can reject a newer schema even after a partially completed upgrade.

Repeat the verification checks. Resume traffic, scheduled jobs and webhook delivery on
only one deployment.
