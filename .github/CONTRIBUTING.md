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

Search issues, open and merged pull requests, and the current source for the
symptom before starting. If someone already has a fix in progress, try their
reproduction and share what you found. For a compatibility bug, include the smallest
synthetic dataset and request that show the difference. Specify the API date,
perspective and caller role when they matter. A Studio screen recording helps
with interaction bugs. Check every frame for credentials and private data.

For a new feature, describe the task someone is trying to complete and where
the current workflow breaks down. Include the smallest example of the proposed behavior.

## Contributor setup

Install the [pinned Rust toolchain](../rust-toolchain.toml), Docker with Compose,
[`mkcert`](https://github.com/FiloSottile/mkcert) (run `mkcert -install` once
for local HTTPS), Node.js 26 and [pnpm](../apps/console/package.json). On Linux `x86_64`, also install `nasm`,
`pkg-config` and `build-essential`.

**Try the Console with sample data** from the repository root.

```sh
cargo xtask dev --demo
```

Open the printed HTTPS URL and sign in using the private login file. In
**Projects**, open the project, select **GROQ** and run `count(*[_type == "post"])`.
Expect **3**. The [demo walkthrough](../deploy/dev/demo.md) shows how to follow
an author reference and inspect the SQL. Ctrl+C removes the temporary database.

Run `cargo xtask doctor` to check local prerequisites or add `--json` for scripts.
For an empty Console, run `cargo xtask setup --services` then `cargo xtask dev --console`.

**Full Studio + upstream test-suite setup** (clones pinned Studio, `@sanity/client`
and Playwright):

```sh
cargo xtask setup
cargo xtask dev
```

Open the Studio URL printed by `cargo xtask dev` and choose **Liberty dev login**.
Ctrl+C stops Studio and the API server.

| Goal | Command |
| --- | --- |
| Open the [Console](../apps/console/README.md#run-locally) with live reload | `cargo xtask dev --console` |
| Try an optimized server and a built Studio | `cargo xtask dev --release` |
| Run verification (needs `cargo-nextest`, `cargo-deny`, `cargo-shear`, `typos`) | `cargo xtask verify` |
| Print local environment variables, including credentials | `cargo xtask env` |

The [development configuration](../deploy/dev/devenv.toml) defines ports and seed data.
Set `LIBERTY_STUDIO_PORT` to change the Studio port. **`cargo xtask dev --fresh`
deletes the development database** before reseeding it.

## Make a change

1. Follow the [local setup](#contributor-setup) and create a branch.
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

Keep compatibility tests independent of the hosted service. Work from the
published GROQ specification, open-source clients and test suites, and public
documentation. Don't benchmark, probe or record Sanity's hosted API for
Liberty: its terms restrict that. If an upstream case fails, fix the behavior in Liberty. Preserve the comparison, test inputs
and expected failure criteria.

## Check the result

Run these commands from the repository root as the change takes shape.

| When | Command |
| --- | --- |
| Checking local Console prerequisites | `cargo xtask doctor` |
| Checking project structure and documentation | `cargo xtask tidy` |
| Running checks affected by your diff | `cargo xtask verify --affected` |
| Replaying unexpected cases from the last run | `cargo xtask verify --failed` |
| Running lint, unit, conformance and contract checks | `cargo xtask verify` |
| Checking the committed change on a clean working tree | `cargo xtask ready` |

Use the [verification guide](../docs/verification.md) to choose checks by
subsystem or [replay a single case](../docs/verification.md#replay-a-compatibility-case).
If a shared API changes, identify which clients use it. For example, a publish
fix may affect both Studio and `@sanity/client`. Report what you checked in
each affected client and any gaps.

Include the failing case ID and a short, redacted excerpt in your pull
request when available. Never paste the output of `cargo xtask env`,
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
