# Verification guide

Start with [local setup](../README.md#try-it-locally). Run Rust commands
from the repository root. Choose the fastest check that reproduces the
problem, then widen the scope before submitting a change.

## Focused checks

| Change | Command |
| --- | --- |
| One Rust crate, for example GROQ | `cargo nextest run -p liberty-groq` |
| Tests matching a name | `cargo nextest run -p liberty-groq -E 'test(parser)'` |
| GROQ compatibility | `cargo xtask verify --stage conformance --suite groq-suite` |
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
