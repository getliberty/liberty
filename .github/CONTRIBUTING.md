# Contributing to Liberty

A failing query, a confusing setup step or a small test that reproduces a bug
can be a useful first contribution. If the problem could expose private data or
bypass permissions, use the [security reporting instructions](SECURITY.md).

Please follow the [code of conduct](CODE_OF_CONDUCT.md) in issues and reviews.

## Choose the scope

Small fixes, documentation corrections and regression tests can go straight
to a pull request. For a feature, schema change or broad refactor, start an
issue and agree on the scope with a maintainer before writing the patch.
Keep unrelated cleanup separate so a reviewer can reproduce one problem at
a time.

Submit only changes you have the right to share under the [MIT license](../LICENSE).
Preserve upstream attribution and call out any third-party code or assets.

## Show the problem

Search existing issues first. For a compatibility bug, include the smallest
synthetic dataset and request that show the difference. Specify the API date,
perspective and caller role when they matter. A Studio screen recording helps
with interaction bugs. Check every frame for credentials and private data.

For a new feature, describe the task someone is trying to complete and where
the current workflow breaks down. Include the smallest example of the proposed behavior.

## Make a change

1. Follow the [local setup](../README.md#try-it-locally) and create a branch.
   Use the [Console walkthrough](../apps/console/README.md#run-locally) for UI work.
2. Start with a failing test or a reproducible example. For a client issue,
   check the response status, headers and body. For a listener, check event
   order too. Run against your local instance with synthetic data.
3. Find the owning crate in the [architecture map](../ARCHITECTURE.md).
   Reuse its types and validation rules. Change generated files through their
   generator. Keep upstream suites and fixtures intact.
4. Run the smallest relevant test again. For example, a GROQ change can
   start with `cargo nextest run -p liberty-groq`. For Console changes,
   run `pnpm check` in `apps/console`.

Keep compatibility tests independent of the hosted service. If an upstream
case fails, fix the behavior in Liberty. Preserve the comparison, test inputs
and expected failure criteria.

## Check the result

Run these commands from the repository root as the change takes shape.

| When | Command |
| --- | --- |
| Checking project structure and documentation | `cargo xtask tidy` |
| Finding checks affected by your diff | `cargo xtask verify --affected` |
| Running lint, unit, conformance and contract checks | `cargo xtask verify` |
| Checking the committed change on a clean working tree | `cargo xtask ready` |

For focused checks by subsystem, see the [verification guide](../docs/verification.md).

For unexpected results, open `target/verify/reports/summary.json` and the
corresponding stage report. Include the failing case ID and a short, redacted
excerpt in your pull request. Never paste the output of `cargo xtask env`,
login files, database URLs or raw production logs.

## Using AI tools

AI-assisted contributions are welcome. You’re responsible for what you submit.
Disclose substantial generated changes in the PR.
Read the full diff, check dependencies and run the relevant tests yourself.
Be ready to explain your choices and respond to review. If a tool suggested
a fix you couldn’t verify, describe the uncertainty in the pull request.
Keep private data and credentials out of prompts and shared transcripts.

## Open a pull request

Keep each change focused. Use a scoped commit subject such as
`fix(groq): preserve null values in array projections`. Explain what changed
for users and how you checked it. Include a before-and-after example for UI
changes or measurements for performance claims.

Flag changes to authentication, tenant isolation, database transactions,
locking or other security-sensitive code for human review. For a migration,
explain what happens to existing installations and how to recover if it fails.
