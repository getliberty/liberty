# Maintainer release guide

## Before opening the repository

1. Review the full history, tags, fixtures, CI artifacts and screenshots for
   secrets and personal data. Run a history-aware secret scan and rotate any
   exposed credentials before publication.
2. Confirm distribution rights for the source, assets and bundled dependencies.
   Verify that the [MIT license](../LICENSE) accompanies the source and release
   artifacts. Check [third-party notices](../docs/third-party-notices.md) against
   what ships, including fonts, icons and other bundled assets.
3. Set up a monitored private contact for [conduct reports](CODE_OF_CONDUCT.md).

## GitHub setup checklist

These steps need repository access. Check them again after a repository transfer.

- [ ] Confirm the owner, repository name, default branch and visibility. Set the
      description, topics and social preview image. Add a homepage only after
      verifying the destination.
- [ ] Enable Issues and check the bug and feature forms. Keep blank issues
      available for private contact requests. Check the [support guide](SUPPORT.md)
      and [contribution instructions](CONTRIBUTING.md) from a fresh checkout.
- [ ] Create or review issue labels. Seed a few genuine `good first issue`
      tasks with a reproduction, a likely starting file and a way to verify success.
- [ ] Enable Discussions and choose a category for questions. Once the public
      URL works, link it in the issue form configuration and [support guide](SUPPORT.md).
- [ ] Confirm [CODEOWNERS](CODEOWNERS) resolves to a maintainer with write access.
      Open a test pull request and check review routing and the checklist.
- [ ] Protect the default branch against force pushes and deletion. Require pull
      requests and the [CI checks](workflows/ci.yml) that run on them. Test the
      merge path for the sole maintainer before requiring owner approval.
- [ ] Restrict release tag creation, updates and deletion. Check Actions permissions
      for untrusted pull requests and verify the release workflow can publish
      packages and attestations. Confirm package visibility separately.
- [ ] Enable private vulnerability reporting when available. Test the
      [reporting path](SECURITY.md) from a non-maintainer account.
- [ ] Install the Renovate app for this repository. Check the first update
      against the [repository configuration](renovate.json5) and CI results.
- [ ] Enable dependency alerts, secret scanning and push protection where available. Assign
      someone to monitor alerts and confirm how to rotate affected credentials.
- [ ] Review **Insights → Community Standards** and verify that the license,
      security policy, contribution guide and templates are discoverable.

## Prepare a candidate

1. Choose a version and update the workspace package version in Cargo.toml.
   Regenerate the lockfile through Cargo and run `pnpm generate` in apps/console.
   Check the resulting dependency and schema diff for unrelated changes.
2. For a new minor version, update the default image tag in
   [`compose.yaml`](../deploy/compose/compose.yaml) and [`coolify.yaml`](../deploy/compose/coolify.yaml).
   The release workflow refuses a tag that does not match them.
3. Move the relevant [Unreleased notes](../docs/CHANGELOG.md) under a dated
   version heading. Keep an Unreleased section for the next change. Lead with
   breaking changes, required operator action and security fixes safe to disclose.
4. Rehearse the [upgrade and rollback](../deploy/UPGRADING.md) from the previous
   supported build. For a first release, exercise a fresh install and recovery.
   Record the exact build, migration time and verification results.
5. Run the [contribution checks](CONTRIBUTING.md#check-the-result) on the candidate.
   Run the [release workflow](workflows/release.yml) manually on the reviewed
   revision. Inspect both Linux artifacts and notices. This rehearsal skips the
   tag validation and image publication jobs.

## Publish and verify

An authorized maintainer tags the reviewed commit with the exact workspace
version prefixed by `v`. The [workflow](workflows/release.yml) owns the accepted
version format and publication checks. Treat published tags as immutable.

The workflow publishes to `ghcr.io/<owner>/<repository>` in lowercase.
Both stable and prerelease builds get a `sha-<short-commit>` tag. The
[pinned Docker metadata action](https://github.com/docker/metadata-action/blob/c299e40c65443455700f0fdfc63efafe5b349051/README.md#typesemver)
also creates the following version tags.

| Example Git tag | Version tags updated on GHCR |
| --- | --- |
| `v0.1.0-alpha.1` | `0.1.0-alpha.1` only |
| `v0.1.0` | `0.1.0`, `0.1`, `latest` |

After publication and attestation, copy the digest-pinned `LIBERTY_IMAGE`
assignment and commands from the run summary into the release notes. Check
that a signed-out user can [pull the image and check its version](../deploy/compose/README.md)
before announcing public availability.

Verify both architectures, checksums, attestations and the image digest.
Smoke-test the published image against a disposable deployment. Create the
release entry with the matching source, release notes, upgrade instructions,
digest and verified downloads. Preserve binaries, checksums and notices outside
expiring workflow artifacts. If a release fails verification, flag the affected
version, document recovery and issue a new version for the fix.
