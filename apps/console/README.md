# Liberty Console

Manage projects, organizations and access, run read-only GROQ queries and inspect
runtime telemetry. For a permanent installation, start with the [deployment
guide](../../deploy/README.md#admin-console). The local walkthrough below uses a
disposable database.

## Who can sign in

Use an active password account with a project membership, an organization
membership or instance administration. Your role determines which actions you
can take. A project viewer can inspect their project. A project administrator
can also manage its members. Only instance administrators can see **Activity**
and runtime telemetry or create organizations.

The server checks access on every request. Losing the last membership blocks
Console access unless you still administer the instance. See [member
setup](../../deploy/README.md#console-access) for a least-privilege example.

## Run locally

Use the [repository Rust toolchain](../../rust-toolchain.toml), Docker with Compose,
Node.js 26 and the pnpm version pinned in [package.json](package.json). Install
[mkcert](https://github.com/FiloSottile/mkcert#installation) and run `mkcert -install`
once to trust its local certificate authority.

For three example posts and two authors, follow the [seeded demo](../../deploy/dev/demo.md).
Run `cargo xtask dev --demo` instead of the two commands below.

For an empty private dataset on a new machine, run `cargo xtask setup --services` from the repository root to create
the local PostgreSQL password and start the development services. Skip this if you
already ran `cargo xtask setup`. Start the Console from the same directory.

```sh
cargo xtask dev --console
```

1. Open the **Console** URL printed in the terminal. The default is
   [https://127.0.0.1:5173/console/](https://127.0.0.1:5173/console/).
2. Open the private login file named in the same terminal. Use the email on line one
   and the random password on line two. Each run has new credentials.
3. Open **Projects**, choose the seeded project and select **GROQ**. Run
   `count(*)` to check the connection. Zero is a valid result on a fresh dataset.

The command starts Vite and the Rust Console listener with a temporary instance
administrator, project, organization and private dataset. **Ctrl+C** stops both
listeners, deletes the login file and drops the scratch database. The checkout's test
PostgreSQL service stays available for reuse.

Use `cargo xtask dev --console --release` for Vite preview and an optimized server. The
default development mode supports hot reload.

### If startup or sign-in fails

| Symptom                   | What to check                                                                                                                                                      |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Port in use               | The browser connects to `LIBERTY_CONSOLE_PORT` (5173). Vite proxies API requests to `LIBERTY_CONSOLE_API_PORT` (7351) on loopback. Choose two distinct free ports. |
| Certificate warning       | Run `mkcert -install` as the user running the browser, restart the browser and open the printed HTTPS URL.                                                         |
| Database override refused | Unset `LIBERTY_TEST_DATABASE_URL` in the launching shell. Check that Docker is running.                                                                            |
| 401                       | A session check before sign-in can return 401. If login fails, check the current run's login file.                                                                 |
| 403                       | Use the exact printed host and port. On a deployed instance, also verify the account's membership or instance grant and the proxy headers.                         |
| Signed in but no projects | Check project memberships. Instance administration alone grants no project role.                                                                                   |
| A command returns 404     | Check the resource and the caller’s permissions. A missing resource and a denied command can both return 404.                                                      |

For a second checkout, override the [local defaults](../../deploy/dev/devenv.toml) for
one run. Use separate browser profiles for concurrent logins on the same host because
cookies are shared across ports.

```sh
LIBERTY_CONSOLE_PORT=5180 LIBERTY_CONSOLE_API_PORT=7360 cargo xtask dev --console
```

## Find and manage resources

Choose **System**, **Light** or **Dark** in the top bar. The browser remembers the choice
when local storage is available. Collapse the sidebar to keep section icons in reach
while giving the workspace more room.

Press **⌘K** or **Ctrl+K** to search loaded projects, organizations, datasets and
sections. Use the arrow keys and Enter to open a match. Use **Load more** in a directory
to extend the search. The server supplies role hints and allowed actions through
`principal.me` and checks permissions again on every command.

- **Home** shows project activity, pending requests, invitations and webhook
  failures where permitted. Host diagnostics live under **Runtime** for instance administrators.
- **Projects → Overview** shows dataset activity, people, tokens and delivery
  counts. A trailing `+` means the count reached its cap. Open **MCP settings**
  to inspect or change the project's Content MCP policy.
- **Datasets → Fork** creates a writable copy from the current head, an RFC 3339
  timestamp or a transaction revision. Check the target visibility before applying.
  Mirror replicas show the last sync time and checkpoint. A quiet source can have
  an old sync time. Open **Replication details** for cutover instructions before
  promoting a replica.
- **Members**, **API tokens**, **Webhooks** and **Organization members** support
  arrow-key selection. Enter moves into the detail and Escape closes it. A link
  with `?selected=<id>` reopens the record. On narrow screens, browse with the arrow keys, then press Enter or Space to open a sheet.
- **Users** lets instance administrators search all local accounts by name,
  ID or email, filter instance administrators, and inspect grant dates, status
  and membership counts. Manage project and organization roles in their member
  views. Select an account to edit its display name. **Invite administrator**
  issues an invitation for a new or existing account. You must have signed in
  within the last ten minutes. If prompted, sign out and sign in again before
  retrying. Sending another invitation
  to that address replaces the pending code. To cancel one by email, select
  **Cancel a pending invitation**. For direct grants, revocation and recovery,
  use the [local operator commands](../../deploy/README.md#provision-and-recover-human-instance-administrators).
- **Usage** lets project administrators inspect [project history](../../deploy/compose/metrics.md#project-usage)
  and export the selected series. The current counts come from the project overview.
- **Management activity** lists instance-wide changes and refusals. Use
  **Refresh latest** to include newly committed events.

Review a proposed change before applying it. Destructive actions ask for the
identifier shown in the confirmation. Save API tokens, invitation codes and new webhook
secrets securely when shown. Leaving the page clears the displayed value.

To accept an invitation, sign out and choose **Have an invitation code?**
or follow the email link. Enter your invited address and one-time code. Existing
users sign in with their current password. If this is your first account, an
administrator invitation lets you select **Create a new administrator account**
and choose a password. Project invitations require an existing account. See [email setup](../../deploy/README.md#project-invitation-email).

Writes run once. If connectivity drops during a write, check the resource again
before retrying. The server may have completed the action before the response was lost.

## Run and inspect GROQ

In a project, open **GROQ**, choose a dataset and select **Published**, **Drafts** or
**Raw**. Start with **Examples** or paste a query. To filter by document type, expand
**$params**, enter `{"type":"post"}` and run

```groq
*[_type == $type] | order(_createdAt desc)[0...10] {
  _id, title, _createdAt
}
```

Press **⌘Enter** or **Ctrl+Enter** to run. The server evaluates the query. Highlighting
happens locally. Large JSON results start with a preview and **Copy result JSON** copies
the full result. On wide screens, drag the divider or focus it and use the arrow keys.
Double-click or press Enter to restore equal widths.

The receipt reports server elapsed time, compile cache hit or miss and scan count. **SQL
pushdown** breaks down filter, order and slice coverage for each scan and flags
fallbacks. Built-in project administrators can inspect parameterized SQL with
placeholders. After editing, **Restore last run** restores the query and parameters
behind the displayed result without sending another request.

## Read runtime telemetry

On **Runtime**, instance administrators can switch between two measurement sources.

| View                    | What it measures                                                                                                                                                                                                                      |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Live**                | The responding Console host, process and pools, plus database queues. Samples arrive every five seconds while polling is active. Select a gauge and inspect samples with the pointer or arrow keys. Leaving Runtime clears the chart. |
| **1h · 24h · 7d · 30d** | Retained measurements from API nodes. Choose CPU, memory, pool utilization, HTTP traffic, 5xx responses, p95 request latency, p95 database wait or failed webhook attempts. Gaps indicate missing samples.                            |

Select **Host memory** for swap, process RSS and platform-specific diagnostics.
Compressed memory already occupies RAM. **Runtime details** includes listener and cache
figures when available.

History is optional. Configure OTLP export on `liberty serve` and a
Prometheus-compatible query endpoint on `liberty console`. The local walkthrough leaves
history unconfigured. Follow the [metrics guide](../../deploy/compose/metrics.md)
for the optional local service on port 19090 or an existing backend. Collection
continues with the browser closed. A new installation has no past data to backfill.

## Develop and test

Run these commands from `apps/console/`.

| Command                                              | Purpose                                                                                                                 |
| ---------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `pnpm install --frozen-lockfile`                     | Install the app and generator workspace.                                                                                |
| `pnpm exec vitest run test/groq-playground.test.tsx` | Run one focused suite.                                                                                                  |
| `pnpm generate`                                      | Export the Rust management catalog to OpenAPI, then regenerate the client and route tree.                               |
| `pnpm check`                                         | Regenerate from checked-in OpenAPI, run Biome, check both TypeScript projects, run tests and build with bundle budgets. |
| `pnpm build`                                         | Typecheck the app and build `dist/`.                                                                                    |

When adding a command, start in the [Rust
catalog](../../crates/liberty-manage/src/catalog/table.rs). Set permissions and Console
exposure there. Run `pnpm generate` and commit the resulting contract, SDK and routes
together. CI checks for generated drift. Only authentication uses the session endpoints
directly.

- File routes own navigation, URL state and loading. Share feature query options
  between loaders and components. Pass the session client explicitly. Use
  [pagedList](src/features/paging.ts) for cursor lists and the request body as the
  initial page parameter. A null initial value breaks the generated body merge.
- Use [shared writes](src/features/writes.ts) for review, refusal handling and
  invalidation. Map failed writes with `writeMessage` and refresh the affected reads via `changes`. Keep one-time secrets in component state, outside both caches.
  Test access changes and cancellation. A session change discards the router and
  query client and aborts in-flight requests.
- Keep the workspace behind the sign-in import boundary. Use `src/ui/` primitives
  and [theme tokens](src/ui/styles/tokens.css). Include the [console assets](brand/)
  in the build context for signatures, favicons and local Geist fonts. Check light
  and dark themes, narrow layouts, focus, reduced motion and code alignment on touch.

Keep authorization and validation on the server. Review proposed writes
before applying them and show server refusals in context. Clear user-specific
data whenever the signed-in identity changes.

## Serve a deployment

Build the app and server from the same revision. Follow the [administrator
setup](../../deploy/README.md#provision-and-recover-human-instance-administrators) and
[proxy requirements](../../deploy/README.md#admin-console).
Keep the listener private while authentication and proxy configuration are under review.

Serve `dist/` under `/console/` on a dedicated HTTPS origin. Forward `/console/api/` to
the private `liberty console` listener **before** the SPA fallback. Preserve Host,
Origin and the request path. The browser uses a secure session cookie. Bearer tokens
cannot sign in. Vite alone supplies no authentication backend.

Use the same `LIBERTY_KEY_FILE` on both services for webhooks with signing secrets or
custom headers. Keep database credentials and metrics tokens on the server. Verify
sign-in, a direct project URL reload and sign-out across two tabs.

## Transactional emails

The Console server embeds HTML and plain text generated from the same React
tree. The build uses React Email’s renderer and Vite’s module runner. Both
stay out of the browser and the deployed mail path.

- Run `pnpm emails:preview` and open `dist/emails/invitation.html`,
  `dist/emails/administrator.html` or `dist/emails/alert.html` locally. The examples have fictional data and a
  local image. Run again after a production Console build clears `dist`.
- Edit `emails/templates.tsx` for content, `emails/message.tsx` for the
  shared layout and `emails/theme.ts` for client styling. The compiler
  resolves colors directly from the brand kit. Inline light styles cover
  clients that discard dark mode or mobile media queries.
- Run `pnpm emails:build` and commit the regenerated `emails/generated`
  files alongside the source. `pnpm check` compares them byte for byte
  and checks that HTML and plain text carry the same fields.

For a new message, register its component in `templates`, extend the field
contract in `test/emails.test.ts` and bind the fields in the Rust mail adapter.
Keep the preheader generic. Only the server-supplied Console link belongs
in the action URL. Keep codes in body text and the brand mark in the MIME
message so opening mail requires no external images.
