# Verification guide

Start with [local setup](../.github/CONTRIBUTING.md#contributor-setup). Run Rust commands
from the repository root. Choose the fastest check that reproduces the
problem, then widen the scope before submitting a change.

## Focused checks

| Change | Command |
| --- | --- |
| One Rust crate, for example GROQ | `cargo nextest run -p liberty-groq` |
| Tests matching a name | `cargo nextest run -p liberty-groq -E 'test(parser)'` |
| GROQ compatibility | `cargo xtask verify --stage conformance --suite groq-suite` |
| Image URL parsing and round trips | `cargo xtask verify --suite image-url` |
| Recorded JavaScript client requests | `cargo xtask verify --suite client-unit` |
| JavaScript client against a local server | `cargo xtask verify --suite client-integration` |
| Studio browser interactions | `cargo xtask verify --suite studio-e2e` |
| HTTP behavior | `cargo nextest run -p liberty-api` |
| Storage or migrations | `cargo nextest run -p liberty-store` |
| Public Rust examples | `cargo test --doc -p liberty-groq` |
| Structure, duplication and documentation | `cargo xtask tidy` |
| Console | Run `pnpm check` in [apps/console](../apps/console/README.md) |
| Performance | Follow the [benchmarking guide](performance.md#benchmarking) |

Use the [crate map](../ARCHITECTURE.md#code-map) to choose a different
package. For a migration, regenerate the schema with
`cargo xtask schema-snapshot` and review the diff. If SQLx queries changed,
refresh the offline data with `cargo sqlx prepare --workspace` against
a migrated disposable database.

## Replay a compatibility case

After `cargo xtask setup`, try a single upstream image URL test from the
repository root. This example should report one pass.

```sh
mkdir -p target
printf '%s\n' 'image-url:builder.test.ts::builder > automatic format 1' > target/replay-image-url.txt
cargo xtask verify --cases-from target/replay-image-url.txt
```

After an unexpected result, run `cargo xtask verify --failed` before another
verification run replaces the reports. This selects unexpected cases across
suites, including unexpected passes and changes to upstream skips. Lint and
unit suites run in full when affected. A stage or harness error needs a fresh
run of the affected stage. Replay is a partial check and cannot bless changes.

To keep a reusable selection, open `summary.json` in the reports directory printed
by the runner. In the failing stage's file (for example, `conformance.json`),
copy the `id` of each relevant entry in `unexpected`. Save one complete ID
per line in a separate file for each suite. Keep the files outside the
reports directory because each run replaces its contents.

Use `--cases-from` with that file before and after the fix. For a broader
check, run the suite without a filter. The default `cargo xtask verify` stops
at the contract stage, so run client integration and Studio explicitly when
the change affects those workflows.

## Test services

Database tests create and drop disposable databases. Keep `DATABASE_URL`
unset so the nextest setup script starts an isolated PostgreSQL instance
for this checkout. Never point tests at a shared or production database.
Run `cargo xtask testdb down` when you finish. Asset tests also need the
local object store started by `cargo xtask setup --services`.

## Before submitting

1. Run `cargo xtask verify --affected` to see which crates and suites
   the change reaches. Check the selection in the output.
2. Run `cargo xtask verify` for lint, unit, conformance and contract checks.
   For a failure, open the relevant stage report under
   `target/verify/reports/` and reproduce the first unexpected case.
3. Commit the changes and run `cargo xtask ready` on a clean tree. CI also
   checks the Console, generated schema and pull request mutations.

Keep upstream inputs and comparisons intact. When a formerly failing case
passes, confirm it on the full suite before regenerating its expectations
with the same verification command and `--bless`. Review the diff for
unexpected changes. Include the checks you ran and any remaining failures
in the [pull request](../.github/CONTRIBUTING.md).
