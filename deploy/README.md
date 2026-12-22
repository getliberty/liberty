# Deploying Liberty

**Start with [Run Liberty with Docker](compose/README.md).** It covers a server with HTTPS, your
own proxy and Coolify. This page is the reference for everything else.

`dev/` holds the local development services (`cargo xtask setup` starts them; their settings live in
`dev/devenv.toml`).

## Production rehearsal

Use an isolated copy with the release image, Console build and configuration
you intend to deploy. Record the results against that release.

1. Restore a [recovery set](#backup-and-restore), migrate it and check the
   upgrade duration and database locks. Exercise a document query, a revision,
   a fork and an original asset download. Record how much data and downtime
   the recovery costs. Keep a tested path back to the previous release.
2. Check [proxy routing](#behind-a-reverse-proxy) and [Console access](#admin-console)
   with separate users in two projects. Verify that a direct URL cannot
   disclose the other project's usage. Revoke a role and retry with the old session.
   Verify the [operator recovery procedure](#provision-and-recover-human-instance-administrators).
3. Confirm [bucket privacy](#blob-store-bucket) with an unsigned object request.
   Test private assets through the API and check that the CDN cannot serve them
   from another user's cache. Verify access to recovery keys separately.
4. If using [mail](#project-invitation-email), test actual inbox delivery,
   cancellation and single use. Keep the staging relay restricted to test recipients.
5. Check the [collector](#export-traces-metrics-and-logs) for a request from
   each project. Verify [usage](compose/metrics.md#project-usage) after two exports.
   Exercise a failed webhook against a controlled destination. Confirm the
   configured alert route and recovery, then test loss of the collector itself
   with the external monitor. Check that logs exclude request secrets.

## Quick start: a fresh install

From an empty PostgreSQL 18 database to a person who administers the instance and an
organization, with no hand-written SQL. Run these on the trusted operator host with
`LIBERTY_DATABASE_URL` set. The test `quick_start_bootstraps_a_fresh_install_without_sql`
(`crates/liberty-server/tests/it/access_cli/bootstrap.rs`) runs the same commands.

```sh
liberty migrate
liberty user create --id ann --name "Ann" --email ann@example.org   # enter the password at the prompt
liberty admin bootstrap --user ann                                   # prints: ann  default  changed
```

`admin bootstrap` makes the account an instance administrator and an
administrator of the `default` organization (`--organization <id>` names another), in one audited
transaction. Running it again prints `unchanged`. Once another account administers the
instance it refuses. Grant more standing explicitly instead: `liberty user grant-admin` for
the instance, and `liberty org add --organization default --user <id> --role administrator|member`
for the organization. `liberty org set-role`, `liberty org remove --confirm <user>` and
`liberty org list` manage the roles later. An organization always keeps one administrator.
`liberty org create --name <name> [--slug <slug>]`, `liberty org update` and
`liberty org delete --organization <id> --confirm <id>` manage organizations (the `default`
organization and any organization still owning projects cannot be deleted).

Next, create a project. An organization administrator may run the unmodified
`sanity projects create --organization default` through `liberty sanity`. The creator becomes
the project's administrator. As the local operator instead:

```sh
liberty project create --organization default --name "Docs"         # prints the project id
liberty project update --project <id> --name "Documentation"
liberty member add --project <id> --user ann --role administrator
```

Once a project's datasets have been deleted and purged, remove the project with
`liberty project delete --project <id> --confirm <id>`.

Then sign in to Studio as in the next section, starting at its step 2 with `serve`.

Retention of the management audit log is unlimited by default. To prune rows older than a
retention (at least 90 days), check the count with `--dry-run`, then confirm:

```sh
liberty audit prune --retention-days 365 --dry-run
liberty audit prune --retention-days 365 --confirm instance
```

It deletes in batches of 10,000 rows. Each batch has its own transaction and audit row.

To prune on a schedule instead, start `liberty serve` with `LIBERTY_AUDIT_RETENTION_DAYS=365`
(at least 90). Once a day, starting when it starts, the server deletes the older rows in the same
batches, one per second; each batch that deletes rows is audited as actor `system`/`audit-prune`.

## Sign in to Studio locally

Stock Studio can use Liberty's password form through its built-in provider picker. This example
uses a private dataset and one local project administrator. It needs no authentication plugin,
injected token or DNS rewrite.

1. Set `LIBERTY_DATABASE_URL` to a fresh local PostgreSQL 18 database. Run these commands once
   for a new project in an empty directory. For a migrated dataset, skip this step and use its
   project ID and dataset throughout. The sample document assumes a Studio schema with a `post`
   document and a string field named `title`.

   ```sh
   liberty migrate
   printf '%s\n' '{"_id":"first","_type":"post","title":"Smoke article"}' > article.ndjson
   liberty seed --project smokelake --dataset production --acl-mode private --documents article.ndjson
   ```

2. Create the account, entering the password at the prompt. Grant project membership and start
   the API in the same shell. The redirect requires an explicit origin for the project, even in
   development. The scheme, hostname and port must match the browser's Studio origin exactly.

   ```sh
   liberty user create --id author --name "Test Author" --email user@example.test
   liberty member add --project smokelake --user author --role administrator
   liberty serve --listen 127.0.0.1:27933 --cors-origins smokelake=http://localhost:27934
   ```

3. In your existing Studio's `defineConfig`, set these **workspace** options alongside your
   schema and tools. Keep the default authentication settings. Studio prepends the project ID,
   so the API requests go to `smokelake.localhost:27933`. Setting only `auth.apiHost` misses
   other workspace clients.

   ```ts
   projectId: 'smokelake',
   dataset: 'production',
   apiHost: 'http://localhost:27933',
   ```

4. In another terminal, start Studio on the allowed origin. For a Vite app embedding
   `<Studio config={config} />` with Vite installed locally, run
   `./node_modules/.bin/vite --host 127.0.0.1 --port 27934 --strictPort`. Open
   `http://localhost:27934` in Chromium. Choose **Email and password**, sign in and open
   **Smoke article** in Structure. Edit the title, wait for **Saved**, then reload. Publish,
   reload again and check the title. Choose **Sign out** from the avatar menu and reload to
   confirm the provider picker returns.

**What to expect.** Studio exchanges a one-time `#sid` for a bearer session. Its default
`dual` mode can show a 401 for a cookie probe before `/users/me` succeeds with the bearer.
Cookie-only login and experimental OAuth are unsupported. Use plain HTTP only for this short
loopback check. For regular use, configure [HTTP/2 for Studio](#http2-for-studio).

The local Chromium check at Studio revision `bfcd7888` verified sign-in, editing, publishing,
reload and sign-out with outbound traffic blocked. Studio still attempted to fetch a font,
check its version and contact the feedback service. Restrict browser egress separately if the
installation must stay offline.
Some optional `/journey/*` requests returned 501 and the agent bundle listener returned 404.

## Sign in to Studio with a linked identity

This optional provider uses the stock Studio provider picker. Password login remains
available. Use the default `dual` setting and set the workspace `apiHost` to the global
API, for example `https://api.example.com`. This is separate from Studio's experimental
OAuth mode, the CLI's loopback login and the MCP access-token flow.

1. Serve the global API and project subdomains over HTTPS. Configure the
   [trusted proxy](#behind-a-reverse-proxy) when it terminates TLS. Keep one API
   process for the login flow, or ensure the same process handles global sign-in,
   callback and project `/auth/fetch`. Pending attempts and session IDs are local
   to one process. A restart during sign-in requires a fresh attempt.
2. Register a confidential web client with your identity provider. Register exactly
   `https://api.example.com/v1/auth/callback/oidc` for the example below. Require
   authorization code, S256 PKCE, `client_secret_basic` and the `openid` scope.
   Obtain the issuer, authorization endpoint, token endpoint and public signing keys
   from the provider. Use one audience, an explicit `JWT` type and a matching key ID.
   Require the exact HTTPS issuer and check the authorized party when present.
   Keep state, codes, tokens, cookies and identifying claims out of logs.
3. Mount the secret as a single-line file readable only by the service account.
   Mount the public JSON Web Key Set separately. Both files load at startup. Update
   keys with overlap and restart before the old key retires. Unknown keys fail closed.
4. Verify the provider's stable subject independently. Link the exact issuer and
   subject to an existing active user with a direct project membership. The issuer
   and subject pair determines the account, regardless of email or profile data.
   Use the same user ID for their other project memberships.

   ```sh
   export LIBERTY_API_SUFFIXES=api.example.com
   export LIBERTY_CORS_ORIGINS=smokelake=https://studio.example.com
   export LIBERTY_OIDC_ISSUER=https://login.example.com
   export LIBERTY_OIDC_CLIENT_ID=studio
   export LIBERTY_OIDC_CLIENT_SECRET_FILE=/run/secrets/studio-client
   export LIBERTY_OIDC_AUTHORIZATION_URL=https://login.example.com/authorize
   export LIBERTY_OIDC_TOKEN_URL=https://login.example.com/token
   export LIBERTY_OIDC_CALLBACK_ORIGIN=https://api.example.com
   export LIBERTY_OIDC_JWKS=/etc/liberty/issuer-public.json
   liberty user link-identity --user "$USER_ID" --issuer "$LIBERTY_OIDC_ISSUER" --subject "$SUBJECT"
   liberty serve
   ```

5. Check the project host's `/v1/auth/providers` for an **OpenID Connect** link to
   the global HTTPS host. The global discovery response omits this Studio provider.
   Choose it from Studio, complete sign-in and verify the user's project permissions
   after a reload and after signing out. Keep callback query strings, cookies and
   redirect headers out of logs, including proxy logs.

To stop new sign-ins through a link, use `liberty user unlink-identity` with the
same arguments. This also removes that identity's MCP link. Unlinking preserves
existing Studio sessions. Remove access or disable the user separately if needed.
The local tests exercise a signed test provider. Rehearse registration, key rotation
and revocation with your actual provider before rollout.

## Read content from a local script

With the server and project from the Studio example, issue a viewer token once.
Store the value in your secret manager. Inject it as `LIBERTY_TOKEN` only into
the process that needs it. Keep tokens out of Studio configuration and browser code.

```sh
liberty token create --project smokelake --role viewer --label local-reader
```

```js
import {createClient} from '@sanity/client'

const client = createClient({
  projectId: 'smokelake',
  dataset: 'production',
  apiHost: 'http://localhost:27933',
  apiVersion: '2025-02-19',
  useCdn: false,
  token: process.env.LIBERTY_TOKEN,
})

console.log(await client.fetch('*[_type == "post"]{_id, title}'))
```

## Provision and recover human instance administrators

Run these commands on a trusted Unix host with `LIBERTY_DATABASE_URL` set
for this installation. Run `liberty migrate` before first setup. Use the
exact ID of an existing active account. To create a dedicated account,
run `liberty user create --id operator --email operator@example.org --name Operator`
and enter the password at the prompt.

```sh
liberty user grant-admin --user operator
```

On a fresh instance, `liberty migrate` can do both: set `LIBERTY_ADMIN_EMAIL` and
`LIBERTY_ADMIN_PASSWORD` in its environment. It creates the account only while the instance
has no administrator and never changes an existing password. Clear the variable before you
revoke the last administrator, or the next run grants it again.

`grant-admin` grants access to instance activity,
runtime telemetry, organization creation and admin discovery. Organization and project permissions still
come from memberships. A user with no project grants can see an empty list.
Granting again preserves the original grantor. Each successful command records
the effective Unix user ID and the target account in the management audit log.

For recovery, first grant another active user access and verify sign-in.
To remove standing, repeat the exact account ID for confirmation.

```sh
liberty user revoke-admin --user operator --confirm operator
```

Revocation also works for a disabled account. It removes instance standing
on the next authorization check. Existing account credentials, sessions and
tenant memberships remain in place. If the last administrator is removed,
a trusted local operator can run the grant command again. Protect database
credentials accordingly.

### Revoke local sessions

After restoring a backup or removing an identity link, review the account's
other sign-in methods and grants. To sign one account out across all projects,
run this command on the trusted operator host. It works for disabled users too.

```sh
liberty user revoke-sessions --user operator --confirm operator
```

The command records the change in the audit log and prints the number of newly
revoked Studio and Console session records, including any expired ones. Repeating
it returns zero unless the user signed in again. See `liberty user revoke-sessions --help`
for the session cache window. Drain and restart all serving processes to close
existing streams and clear caches immediately. This leaves memberships, passwords,
linked identities, API tokens and external OAuth grants in place.

## Console access

Give each person an active password account and a role where they work. For
example, to let a teammate inspect an existing project, run these commands
on the operator host, replacing `<id>` with the project ID.

```sh
liberty user create --id sam --email sam@example.org --name Sam
liberty member add --project <id> --user sam --role viewer
```

Sam can now sign in. To delegate project administration, use the project
`administrator` role. To delegate organization management, use
`liberty org add --organization default --user sam --role administrator`.
Organization administration alone gives no access to project documents.
Custom document roles alone can leave the project list empty.

Only grant instance administration to operators who need instance-wide
privileges. A person with no memberships can still sign in while they
administer the instance. Removing that grant preserves any membership-based
access. The server checks current access at login and on every protected
request. Robot tokens and Studio sessions cannot sign in to the Console.

## Admin Console

The Console shows projects, datasets and direct member assignments. It also lets
authorized users change or remove members, issue or revoke invitations and
answer access requests. Each write requires the same project grant as the CLI.
For removal or revocation, confirm the member or invitation ID before applying
the change. [Invitation delivery](#project-invitation-email)
can use an SMTP relay or a one-time code shared privately. Use a dedicated
HTTPS origin and [provision access](#console-access).

The [Compose files](compose/README.md) start it for you. To set it up yourself:

1. Use the container image, which contains the app. With the bare binary, build the
   [Console](../apps/console/README.md) from the same revision as the server and name
   `apps/console/dist` in `LIBERTY_CONSOLE_APP`.
2. Run `liberty migrate` before starting the listener. Run
   `liberty console --http 127.0.0.1:7351 --host console.example.org` alongside the
   reverse proxy with the database URL in its environment. It listens on another address
   only when `--trusted-proxies` names the proxy. This process has separate
   connection, password hashing and rate limit budgets, so load on the public API cannot
   keep you out. Include them in host sizing. Give it the same `LIBERTY_KEY_FILE` as
   `liberty serve`: without it, the Console refuses webhooks with a signing secret or
   custom headers, as the server does.
3. Terminate TLS at the proxy and reject plaintext connections. Include any
   nonstandard public port in `--host`. Forward every path to the listener with the
   original path, Host, Origin and browser headers. Replace forwarded client addresses
   with the actual client address and trust only the proxy via `--trusted-proxies`.
   Keep credentials and request bodies out of logs. Liberty sets the Content Security Policy and cache headers of the app.
4. Sign in at `https://console.example.org/console/` and open a project with an existing
   membership. Check a direct page reload and sign-out in two tabs. A user who loses
   instance standing can still sign out to revoke the session.

### Project invitation email

By default the inviter shares the one-time code privately. The recipient
needs an existing local password account with the invited address. At
`/console/?invite=1`, enter the account credentials and the code together.
Acceptance can create the first membership. It never creates an account.
Reissuing replaces the previous code.

To send new and reissued Console invitations through your own provider, set
both values in the **Console server** environment and restart it.

```dotenv
LIBERTY_SMTP_FROM=invites@example.org
LIBERTY_SMTP_URL=smtps://USERNAME:PASSWORD@smtp.example.org:465
```

For STARTTLS use `smtp://USERNAME:PASSWORD@smtp.example.org:587?tls=required`.
Percent-encode reserved characters in credentials. A relay requiring no
authentication can omit both username and password. Store the URL in the
operator's secret manager. Keep it out of process arguments, browser builds
and source control. The link uses the configured public Console host. Only
the message body contains the code.

Mail is attempted once after the database commit. A successful handoff means
the relay accepted the message. A timeout can leave the outcome unknown.
On failure, share the displayed code privately or reissue to invalidate it.
The Console stores no plaintext code for retries. Before deployment, invite
a test account, verify receipt and acceptance, then check its project role.

### Administrator invitations and operational email

In **Users**, instance administrators can invite another administrator
and edit display names. Treat the invitation code as a privileged secret.
An existing account must sign in to accept. New recipients set their own
password. The instance grant does not add project or organization memberships.
The local [operator recovery path](#console-access) remains available.

The same SMTP configuration delivers project and administrator invitations.
The server embeds the [branded email layouts](../apps/console/emails/)
and a plain-text alternative. No runtime Node service or tracking pixel
is required. Configure the public Console host before sending invitations.

Set `LIBERTY_ALERT_TO` to a single operator mailbox on **one Console
replica** to opt into operational mail. Configure SMTP and at least one
source. Leave the address unset to use your own alert routing.

- A configured backup status file reports failed jobs and unreadable reports.
  A completed run clears a failed job. Monitor missed schedules separately.
- A configured metrics reader looks for recurring failed or canceled
  webhook deliveries across disjoint rate windows for the API job.
  Missing measurements cannot clear an incident. Inspect per-project
  delivery logs to identify destinations. No payloads are sent by email.

The monitor sends one opening and one recovery notice per observed
transition. Failed handoffs retry after five minutes while the incident
state is still confirmed. State is local and resets on restart. Run
availability checks and host, HTTP and database alerts independently of
the Console. The **Runtime** page is restricted to instance administrators.

## Local MCP discovery

Only run the stdio process on a trusted host. It needs both `LIBERTY_DATABASE_URL`
and `LIBERTY_TOKEN`. An operator can configure a local MCP client to start
`liberty mcp --stdio --project smokelake` with these settings supplied to the
child process. The client can call `project_get` and `dataset_list` with
`{"project":"smokelake"}`. Use `limit` to request fewer rows and pass the last
dataset name as `after` until the result is empty.

Use `--projects` for a person who works across projects. Call `project_list` to see
visible projects and their organization IDs, then pass the selected project ID to
each project tool. `org_list` and `org_get` show only organizations the caller
can read. Direct project access alone does not grant organization access.
`--admin` additionally requires instance administrator standing. All
three modes are read-only and support schema discovery and retrieval.
Only admin discovery offers the console's `role_list`, `member_list`, `invite_list` and
`access_request_list`.
Each requires the corresponding read grant on the requested `project`.
Roles list built-in names and titles. Members list direct user IDs and role
names, including custom assignments. Pass the last `userId` as `after`
until the page is empty. Robots and inherited access are separate.

For document reads, opt in with `liberty mcp --stdio --content-project smokelake`.
Use a dedicated read-only token and a trusted local client. This client can send
retrieved content to its model provider. The caller must belong directly to the
selected project. Dataset and document grants still apply on every call.

- `document_get` takes `project`, `dataset` and an exact `id`. Authorized draft IDs work.
- `groq_query` takes `project`, `dataset`, `query` and optional `params` and `perspective`.
  It defaults to published content. `drafts` previews edits and `raw` returns separate
  authorized versions. Start with a small projection such as `*[_type == $type][0...10]{_id,title}`
  and `{"type":"article"}`.

These tools are unavailable on admin and discovery connections. Remote access requires
the separate OAuth grant described below.

## Remote MCP

Run one process per public hostname. Forward HTTPS requests for `/mcp` and
`/.well-known/oauth-protected-resource/mcp` to its listener. Preserve
Host and Authorization, redact credentials from proxy logs and keep the listener
private. Use the same database as the API. Configure your trusted authorization server
to issue short-lived access tokens with a dedicated RS256 or ES256 signing key.
Mount a public JWKS containing the corresponding key ID and algorithm.
For example, after verifying a user's identity with the provider, an operator runs

```sh
liberty user link-identity --user "$USER_ID" --issuer https://login.example.com --subject "$SUBJECT"
liberty mcp --projects --http 127.0.0.1:8091 --host mcp.example.com \
  --oauth-issuer https://login.example.com --oauth-jwks /etc/liberty/issuer-public.json
```

To rotate or remove an issuer key, edit the JWKS file and send the process
SIGHUP. Check the reload result in the logs. A failed reload keeps the previous
keys. A token revoked only at the issuer can still work until it expires or the
signing key is removed and successfully reloaded.

Connect an MCP client to `https://mcp.example.com/mcp`. Register this exact URL as
the access token audience and grant `liberty.project.read`. The client follows
the bearer challenge to discover the issuer. The issuer handles login and consent.
Its subject must match the link exactly. Email addresses do not establish ownership.
To remove the link, run `liberty user unlink-identity` with the same arguments.

To enable remote project reads, replace `--projects` with
`--oauth-content-client "$REGISTERED_CLIENT_ID"`. This dedicated listener
requires the same HTTPS issuer and JWKS options. Configure the issuer to
obtain explicit consent for that client and **one selected project**, then
issue a short-lived access token with the resource audience, the exact
`client_id`, the `liberty.content.read` scope and a signed string claim
`liberty_project_id`. The selection must come from the trusted consent
flow. Never derive it from a client-supplied profile field.

Tell users during consent that content access includes bulk queries of drafts and
versions they can read. The published default only affects queries that omit the perspective.
Review the model provider's data policy before enabling the content listener.

Pass that project ID to the same project, dataset, schema and content
tools as local project mode. An account with multiple memberships can hold
independent grants simultaneously. Issue a new grant to change projects.
The project directory stays off this listener. If the issuer cannot bind
the signed project ID to explicit consent, enable discovery only.

For admin discovery use a separate process, for example `--admin --http 127.0.0.1:8092
--host admin.example.com`, with the same issuer flags, a dedicated
`https://admin.example.com/mcp` audience and `liberty.admin.read`. Keep both
audiences separate at the issuer. A scope alone grants no project permissions.

With OAuth omitted, HTTP discovery accepts native bearer credentials only.
The HTTP listener never takes a caller identity from `LIBERTY_TOKEN`. Liberty keeps no login
or consent pages of its own for MCP: the external OpenID Connect authorization server owns sign-in
(including password and Google federation) and interactive consent. Use a native MCP client. The
endpoint does not enable cross-origin browser access.

### Remote MCP sign-in recipe (Keycloak + Google federation)

This recipe pairs one standard OpenID Connect provider (**Keycloak 26+**) with optional **Google**
identity federation so one Liberty user can sign in with either a Keycloak password or Google and
reach the same linked Liberty account across Studio, project MCP, and admin MCP. The automated
integration tests (`crates/liberty-server/tests/it/mcp/oauth/sign_in.rs`) verify the Liberty
resource-server side against an in-process signing fixture; run the rehearsal checklist below
against your live Keycloak realm before opening production traffic.

#### 1. Keycloak realm and Google federation

1. Create a dedicated HTTPS realm, for example `https://auth.example.com/realms/liberty`.
   Record this exact URL (no trailing slash) as `ISSUER`.
2. **Enable Google Identity Provider federation (optional):**
   - In Google Cloud Console, create an OAuth 2.0 Web Client with authorized redirect URI
     `https://auth.example.com/realms/liberty/broker/google/endpoint`.
   - In Keycloak **Identity providers → Google**, paste the Google Client ID and Client Secret.
   - Keep **First Login Flow** set to `first broker login` (so an existing Keycloak user who proves
     ownership of their account links to their existing Keycloak user UUID `sub`, rather than
     creating a duplicate `sub`). Both password login and Google login then emit the same stable
     Keycloak `sub` for that person.
3. **Export and filter the realm's public signing JWKS:**
   Keycloak's `/protocol/openid-connect/certs` endpoint includes encryption keys (`use: "enc"`,
   `RSA-OAEP`). Liberty's verifier (`liberty-auth`) requires signature keys only (`use: "sig"`,
   `alg` equal to `RS256` or `ES256`, non-empty `kid`, no private key fields). Export and filter:

   ```sh
   curl -fsS https://auth.example.com/realms/liberty/protocol/openid-connect/certs \
     | jq '{keys: [.keys[] | select(.use == "sig" and (.alg == "RS256" or .alg == "ES256"))]}' \
     > /etc/liberty/issuer-public.json
   chmod 0644 /etc/liberty/issuer-public.json
   ```

   Re-run this export during key rotation (overlap both old and new signing keys in the file first,
   send `SIGHUP` to each `liberty mcp` process, then retire the old key and send `SIGHUP` again).

#### 2. Register clients and RFC 9068 token profiles in Keycloak

Create separate clients/scopes so no access token minted for one surface can ever be replayed on
another:

1. **Studio browser login client (`studio`, confidential):**
   - **Client authentication:** On (`client_secret_basic`). Write the secret as a single line to
     `/run/secrets/studio-client` (`chmod 0400`).
   - **Valid redirect URIs:** `https://api.example.com/v1/auth/callback/oidc` (exact).
   - **PKCE code challenge method:** `S256` required.
   - **ID token profile:** `typ: "JWT"`, `alg: RS256` (or `ES256`), single audience `studio`,
     `nonce` echoed, `iss` = `https://auth.example.com/realms/liberty`.
2. **Client scopes (one per MCP surface):**
   - `liberty.project.read` — audience mapper adding `https://mcp.example.com/mcp` to `aud`.
   - `liberty.content.read` — audience mapper adding `https://content.mcp.example.com/mcp` to
     `aud`, plus consent-driven protocol mappers emitting the user-selected string claims
     `liberty_project_id` and `liberty_content_policy` (`read`, `drafts`, or `publish`,
     never derived from an editable user profile attribute; omitting `liberty_content_policy`
     defaults fail-closed to `read`).
   - `liberty.admin.read` — audience mapper adding `https://admin.example.com/mcp` to `aud`.
   Enable **Display on consent screen** on all three scopes and display the project's
   `contentMcpPolicy` from `project_choices` on the `liberty.content.read` consent screen so the
   user explicitly approves the consented Content MCP level (`read`, `drafts`, or `publish`).
   Lowering a project's level takes effect on the next call; raising it does not widen an existing
   token until new consent mints a higher `liberty_content_policy`.
3. **MCP OAuth clients (PKCE S256, Consent required = On, short access-token lifespan = 300 s):**
   - Configure each MCP client with **RFC 9068 JWT access tokens**:
     - Protected header `typ` set to `at+jwt` (or `application/at+jwt`; Liberty rejects `typ: "Bearer"`
       and `typ: "JWT"` on MCP access tokens).
     - Access token claims: `iss` (exact `ISSUER`), `aud` (exact single resource URL, no trailing
       slash), `sub` (Keycloak user UUID), `client_id` (add a hardcoded/script protocol mapper if
       Keycloak emits only `azp`), `jti`, `iat`, `exp`, and `scope`. Omit `cnf` (sender-constrained
       tokens are rejected).
   - Assign **only** `liberty.project.read` to the discovery client, **only**
     `liberty.content.read` to the dedicated content client (`MCP_CONTENT_CLIENT_ID`), and
     **only** `liberty.admin.read` to the admin client. Never combine audiences on one token, and
     never emit `liberty_project_id` on discovery or admin tokens.

#### 3. Link Liberty accounts and start the services

Verify each user's Keycloak UUID (`sub`) out of band, then bind it to their Liberty account.
Email addresses never establish ownership and linking grants no role on its own:

```sh
export LIBERTY_DATABASE_URL="postgres://..."
export ISSUER="https://auth.example.com/realms/liberty"

# Link one Liberty user to their Keycloak subject (covers both password and Google login in Keycloak).
liberty user link-identity --user ann --issuer "$ISSUER" --subject "<keycloak-user-uuid>"
```

Start `liberty serve` (with Studio OIDC enabled) and three isolated loopback `liberty mcp`
listeners behind your TLS reverse proxy:

```sh
# 1. Studio + Content Lake API (supports password login and Keycloak/Google OIDC via stock Studio picker)
export LIBERTY_API_SUFFIXES=api.example.com
export LIBERTY_OIDC_ISSUER="$ISSUER"
export LIBERTY_OIDC_CLIENT_ID=studio
export LIBERTY_OIDC_CLIENT_SECRET_FILE=/run/secrets/studio-client
export LIBERTY_OIDC_AUTHORIZATION_URL="$ISSUER/protocol/openid-connect/auth"
export LIBERTY_OIDC_TOKEN_URL="$ISSUER/protocol/openid-connect/token"
export LIBERTY_OIDC_CALLBACK_ORIGIN=https://api.example.com
export LIBERTY_OIDC_JWKS=/etc/liberty/issuer-public.json
liberty serve

# 2. Remote MCP — project discovery (https://mcp.example.com/mcp)
liberty mcp --projects --http 127.0.0.1:8091 --host mcp.example.com \
  --oauth-issuer "$ISSUER" --oauth-jwks /etc/liberty/issuer-public.json

# 3. Remote MCP — selected-project content (https://content.mcp.example.com/mcp)
liberty mcp --oauth-content-client "$MCP_CONTENT_CLIENT_ID" \
  --http 127.0.0.1:8093 --host content.mcp.example.com \
  --oauth-issuer "$ISSUER" --oauth-jwks /etc/liberty/issuer-public.json

# 4. Remote MCP — admin discovery (https://admin.example.com/mcp; requires instance-admin standing)
liberty mcp --admin --http 127.0.0.1:8092 --host admin.example.com \
  --oauth-issuer "$ISSUER" --oauth-jwks /etc/liberty/issuer-public.json
```

At your TLS reverse proxy, route **only** `/mcp` and `/.well-known/oauth-protected-resource/mcp`
for each public hostname to its matching port, preserve `Host` and `Authorization`, and
redact `Authorization`, `Cookie`, `Set-Cookie` and callback query strings from proxy logs.

#### 4. Owner production rehearsal checklist

Run every check below against your live Keycloak realm before announcing remote MCP:

1. **Metadata & challenge:** `curl -fsS https://mcp.example.com/.well-known/oauth-protected-resource/mcp`
   (and the same on `content.mcp.example.com` and `admin.example.com`) returns `200` with the exact
   `resource`, `authorization_servers: [ISSUER]`, and `scopes_supported`. Unauthenticated `POST /mcp`
   returns `401` with `WWW-Authenticate: Bearer resource_metadata="...", scope="..."`.
2. **Password + Google sign-in equivalence:** Sign in to Studio via Keycloak password, then in a
   fresh browser context sign in via Keycloak's **Google** button. Confirm both reach the same
   Liberty user ID and respect the user's project role.
3. **Browser consent & project isolation:** Connect an MCP client to `https://mcp.example.com/mcp`,
   approve `liberty.project.read` consent, and confirm `project_choices` returns only directly
   joined projects. Connect to `https://content.mcp.example.com/mcp`, approve `liberty.content.read`
   for project A, verify `groq_query` succeeds on project A and fails on project B.
4. **Admin MCP separation & non-admin refusal:** Connect an instance administrator to
   `https://admin.example.com/mcp`, approve `liberty.admin.read`, and confirm `audit_list` works.
   Repeat with a linked non-admin account (even with a valid `liberty.admin.read` token from
   Keycloak) and confirm `401`.
5. **Cross-audience refusal:** Replay the discovery token against `admin.example.com/mcp` and
   `content.mcp.example.com/mcp`, and replay the admin token against `mcp.example.com/mcp`. Every
   cross-surface call must return `401` with `error="invalid_token"`.
6. **Immediate revocation & key rotation:**
   - Run `liberty user revoke-admin --user <id> --confirm <id>` and confirm the unexpired admin
     JWT fails on the very next call.
   - Run `liberty user unlink-identity --user <id> --issuer "$ISSUER" --subject "<sub>"` and
     confirm all three MCP surfaces reject unexpired tokens immediately.
   - Rotate the realm signing key in Keycloak, publish both keys to `/etc/liberty/issuer-public.json`,
     send `SIGHUP` to each `liberty mcp` process, verify logs report `OAuth JWKS reload` succeeded,
     then remove the retired key and send `SIGHUP` again.

## HTTP/2 for Studio

Studio needs HTTP/2 between the browser and the API. It keeps several `/data/listen` event streams
open, and over HTTP/1.1 a browser opens at most 6 connections per origin: once the streams hold
them, every other request waits and Studio stalls. Browsers speak HTTP/2 only over TLS, so give the
browser TLS in one of two ways:

- **Native TLS**: set `LIBERTY_TLS_CERT` (PEM certificate chain, leaf first) and
  `LIBERTY_TLS_KEY` (its PEM private key). The server then serves TLS on `LIBERTY_LISTEN`,
  offering HTTP/2 and HTTP/1.1 by ALPN. Set both or neither; a missing or unreadable file stops the
  server at startup with the variable and file named. Certificates are read once: restart the
  server to load a renewed one.
- **A reverse proxy** that terminates TLS and speaks HTTP/2 to browsers (it may speak HTTP/1.1 or h2c
  to Liberty). Behind one, list it in `LIBERTY_TRUSTED_PROXIES` (see below).

Without either, the server logs at startup that it serves plain HTTP and points here.
`cargo xtask dev` uses native TLS with a certificate from [mkcert](https://github.com/FiloSottile/mkcert).

## Export traces, metrics and logs

Export is off until you configure an endpoint. With a local collector accepting OTLP/HTTP
protobuf and a migrated database selected through `LIBERTY_DATABASE_URL`, run this short
check in a separate shell. Stop any server already using the default port first.

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 OTEL_TRACES_SAMPLER=always_on liberty serve
```

From another terminal, run `curl --fail http://127.0.0.1:7350/health`. Stop the server with
Ctrl-C to flush pending batches. In the collector, look for a `GET /health` span,
`http.server.request.duration` and the startup log. If exports are missing, check the server
logs for delivery failures. A clean process exit alone does not confirm delivery.

With metrics enabled, alert on increases in `liberty.otlp.request_failures`. This counter
covers transport failures and non-2xx HTTP responses across all three signals, counting each
failed attempt, including retries. It cannot tell you how many records were lost. A metrics
outage becomes visible here only after a later collection succeeds, so also monitor missing
metrics and check the shutdown report for final delivery failures.

`liberty import` accepts the same OTLP settings. During a long run, watch
`liberty.import.writes` for newly committed document writes and
`liberty.import.asset.files` for processed files, including refused or skipped files.
These cumulative counters start afresh in each process. A resume skips writes from
earlier checkpoints and can revisit files. Use the stdout report to check what arrived.

On exit, `liberty.import.attempts` records `liberty.outcome` as `complete`, `failed`
(an incomplete report) or `error` (the command failed). At the default log level the
same outcome appears on a sampled `liberty.import` span and an `import finished` log
when their signals are enabled. Import diagnostics stay on stderr. No job IDs or
dataset labels are attached. Keep `import-check` offline for preflight.

For normal operation, omit the sampling override. Set `OTEL_SERVICE_NAME` to distinguish
deployments. The base URL adds `/v1/traces`, `/v1/metrics` and `/v1/logs`. To export just one
signal, omit the base URL and supply its full URL, for example
`OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://127.0.0.1:4318/v1/metrics`. For remote collectors
use HTTPS. Supply credentials through `OTEL_EXPORTER_OTLP_HEADERS` as comma-separated
`key=value` entries with percent-encoded values. Every configured endpoint receives those
headers. See `liberty serve --help` for supported settings.

### Console diagnostics

The Console accepts the same OTLP options as the API server. Give the
process a distinct `OTEL_SERVICE_NAME` such as `liberty-console` and set
`LIBERTY_METRICS_JOB` to the **API** job when reading retained history.
Use JSON logs for collection with `--log-format json`. Correlate a reported
request ID with the request span. Review command refusals in **Management
activity**, and inspect webhook attempts in the project delivery log.
Keep bodies, passwords, codes, authorization headers and URL parameters
out of reverse proxy logs.

### Metrics

[Set up Console history with Prometheus](compose/metrics.md) for a single host or connect
an existing metrics backend. The server pushes cumulative metrics through OTLP every 60 s.
Use the native Prometheus OTLP receiver or a Collector as shown below. Telemetry adds no
listener or `/metrics` route.

Every attribute is a closed value (a method, route template, status, gate, result) or a
configured name; no instrument carries a document, transaction, hook or request id, a token, a URL
or a client address. Only the `liberty.tenant.*` instruments name a project and dataset, and only
for the first 1,024 pairs that succeeded. Units, descriptions, attributes and buckets are defined
once, in `crates/liberty-core/src/telemetry/instrument/table.rs`; this list names each instrument
(a test keeps the two in step).

| Area | Instruments | Watch |
|---|---|---|
| HTTP | `http.server.request.duration`, `http.server.request.body.size`, `http.server.response.body.size`, `http.server.active_requests` | p99 per `http.route`; 5xx share |
| Tenants | `liberty.tenant.requests`, `liberty.tenant.request.duration`, `liberty.tenant.query.steps`, `liberty.tenant.response.bytes`, `liberty.tenant.overflow` | `liberty.outcome` of 401/403; overflow above 0 |
| Admission | `liberty.admission.in_use`, `liberty.admission.capacity`, `liberty.admission.refused` | refusals by `liberty.gate` (`requests` includes the request-body memory pool; `peer_connections`, `network_connections`, `light_peer_reserve` and `proxy_connections` are connections closed at accept by their cap) |
| Caches | `liberty.cache.hits`, `liberty.cache.misses`, `liberty.cache.evictions` | hit ratio by `liberty.cache.name` (`credential`, `grant_filter`, `cors_origins`, `groq_compile`); evictions that keep climbing mean a bound is too small |
| Database pool | `db.client.connection.count`, `db.client.connection.limit`, `db.client.connection.pending_requests`, `db.client.connection.wait_time`, `db.client.connection.timeouts`, `db.client.operation.duration` | waits and timeouts |
| Queries | `liberty.query.steps`, `liberty.query.scans` | scans with a `liberty.pushdown.fallback` |
| Writes | `liberty.commit.duration`, `liberty.sequencer.halted` | count with `liberty.commit.result` = `conflict`; halted above 0 |
| Listeners | `liberty.listen.delivery_lag` | p99 above 1 s (a resume backfill counts its age) |
| Webhooks | `liberty.webhook.attempt.duration`, `liberty.webhook.delivery.lag` | `liberty.webhook.result` = `failed`; lag |
| Workers | `liberty.worker.pass.duration`, `liberty.worker.backoff`, `liberty.release.scheduler.attempts` | `liberty.worker.result` = `error` by `liberty.worker` (`access_revalidation` is the revocation poll: its failures fail cached credentials closed) |
| Assets | `liberty.transform_cache.hits`, `liberty.transform_cache.renders`, `liberty.transform_cache.writes`, `liberty.transform_cache.memory`, `liberty.gc.sweeps`, `liberty.gc.verdicts`, `liberty.gc.object_failures`, `liberty.gc.staging`, `liberty.gc.last_sweep` | GC age; render share |
| Import | `liberty.import.attempts`, `liberty.import.writes`, `liberty.import.asset.files` | see above |
| Host | `liberty.host.cpu.ratio`, `liberty.host.memory.ratio` | Fraction of host CPU and physical memory in use at collection time |
| Process | `liberty.runtime.tasks`, `liberty.runtime.global_queue.depth`, `process.memory.usage`, `liberty.log.suppressed`, `liberty.log.dropped`, `liberty.otlp.request_failures` | a growing queue; export failures |

A Collector that receives OTLP from Liberty and serves Prometheus (`otelcol-contrib`; keep the
batch processor, and put the Collector on a private network: it accepts unauthenticated OTLP):

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
processors:
  batch: {}
exporters:
  prometheus:
    endpoint: 0.0.0.0:8889
    resource_to_telemetry_conversion:
      enabled: true
service:
  pipelines:
    metrics:
      receivers: [otlp]
      processors: [batch]
      exporters: [prometheus]
```

Run Liberty with `OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318` and scrape `collector:8889`.
Prometheus names add unit suffixes: `http.server.request.duration` becomes
`http_server_request_duration_seconds`.

## Sizing memory

`liberty serve` sizes its memory budgets from the memory it may use: the lowest cgroup limit on its own cgroup
and its ancestors (`memory.max` on cgroup v2, `memory.limit_in_bytes` on v1), else physical RAM, else (unreadable)
a 4 GiB host. It logs the values it uses once at startup (`memory plan`). Three quarters of that memory is shared
by the budgets; the last quarter is left to the process itself, the page cache, replies being staged and a
PostgreSQL on the same host. The budgets share it by weight, each between a floor and a ceiling
(`liberty_core::MemoryPlan`, where the weights live):

| Budget | Flag (wins over the plan) | Floor |
|---|---|---|
| query evaluations | `LIBERTY_DB_QUERY_MEMORY_MIB` | 256 MiB |
| request text | `LIBERTY_BODY_MEMORY_BYTES` | the largest request once parsed (1,913 MiB with the default 10 MiB bodies) |
| image decodes | `LIBERTY_ASSET_DECODE_MEMORY_BYTES` | one decode at 256 megapixels (977 MiB) |
| upload bodies | `LIBERTY_ASSET_UPLOAD_MEMORY_BYTES` | the largest image upload (100 MiB) |
| transformed images | `LIBERTY_ASSET_TRANSFORM_CACHE_BYTES` | none |
| compiled GROQ queries | none | its whole size (`QueryCacheLimits`): counted, not sized |

The last three exist only with asset storage (`LIBERTY_BLOB_URL`). What that gives, in MiB (pinned by the test
`the_budgets_per_host_size`):

| Memory | Assets | Query | Request text | Decodes | Uploads | Transforms |
|---|---|---|---|---|---|---|
| 3 GiB | no | 358 | 1,913 | — | — | — |
| 4 GiB | no | 1,126 | 1,913 | — | — | — |
| 5 GiB | yes | 733 | 1,913 | 977 | 122 | 61 |
| 6 GiB | yes | 1,348 | 1,913 | 977 | 224 | 112 |
| 8 GiB | yes | 2,190 | 1,913 | 1,460 | 365 | 182 |
| 16 GiB | yes | 5,461 | 1,913 | 2,048 | 512 | 256 |
| 64 GiB | yes | 21,845 | 4,096 | 2,048 | 512 | 256 |

A budget is a ceiling on what concurrent work may hold, not an allocation: past it, work is refused with 503
instead of the host running out of memory. Each budget keeps its floor, so the largest legal request of its kind
still runs; on a host too small for the floors (below about 2.9 GiB without assets, 4.3 GiB with them) the server
starts anyway and logs a warning naming the smallest host that fits. To run on less, lower the floors:
`LIBERTY_MAX_QUERY_BODY_BYTES` and `LIBERTY_MAX_MUTATE_BODY_BYTES` set the request text floor (each byte of
text is charged what parsing it may cost at worst, measured: `HttpLimits::PARSED_BYTES_PER_TEXT_BYTE`). A value
below its floor is refused at startup, together with every other limit that does not fit, each naming its flag.

One client address may hold an eighth of the request text memory (at least one largest request), at most
`LIBERTY_MAX_CONNECTIONS_PER_PEER` connections (an IPv6 address counts as its /64), at most
`LIBERTY_MAX_EXPORTS_PER_PEER` concurrent dataset exports (of `LIBERTY_MAX_CONCURRENT_EXPORTS`), and its network (an IPv6 /48,
an IPv4 /24) at most `LIBERTY_MAX_CONNECTIONS_PER_NETWORK`. The last sixteenth of `LIBERTY_MAX_CONNECTIONS`
is kept for addresses that hold fewer than eight connections, so browsers and probes still connect when many
addresses each hold many. Doc, project and settings requests wait for a few pooled connections; one address may
queue at most 64 of them, past which its requests are shed with 503, so one client's burst does not make
everyone else's Studio wait.

## Sizing threads

Every command runs on a Tokio runtime sized from the CPUs the host gives the process
(`std::thread::available_parallelism`: its affinity mask, lowered on Linux to its cgroup's CPU quota), and `serve`
logs the values it uses once at startup (`thread plan`, beside `memory plan`; `liberty_core::ThreadPlan`, where
the rule lives and its test pins the table per host size):

| Threads | Flag (wins over the plan) | Planned |
|---|---|---|
| async workers | `LIBERTY_WORKER_THREADS` | one per CPU |
| blocking work at once | `LIBERTY_MAX_BLOCKING_THREADS` | the read pool (`LIBERTY_DB_MAX_CONNECTIONS`) + image jobs (one per CPU) + password checks (4) + 16 |
| image encoders | none | one per image job: each encode runs on its job's thread |

Every long blocking task holds one of those gates (a query evaluation a read connection, an image job a compute
permit, a password check a verify permit), so the cap never makes gated work wait; the 16 are for short work no gate
counts. Idle blocking threads exit after 10 seconds. When the CPUs cannot be read the plan assumes one and logs a
warning; set both flags then.

## Document indexes

Queries that filter or sort a large dataset by an attribute such as `slug.current` need an index for it.
Add one with the database online, then restart the servers, which read the list of indexes at startup:

```sh
liberty index create slug.current
liberty index list
```

The [performance guide](../docs/performance.md#index-the-attributes-you-query) lists what each kind serves
and costs. Indexes belong to the database and cover every dataset in it.

## Behind a reverse proxy

Every connection then comes from the proxy's address, so without more the per-client caps
(`LIBERTY_MAX_CONNECTIONS_PER_PEER`, `LIBERTY_MAX_CONNECTIONS_PER_NETWORK`,
`LIBERTY_MAX_EXPORTS_PER_PEER`, the store-slot requests one client may queue, and each client's part of
`LIBERTY_BODY_MEMORY_BYTES` and of the query result memory) would be
the whole server's: one slow upload would make everyone's writes 503.

Set `LIBERTY_TRUSTED_PROXIES` to the proxies' addresses or CIDR networks, comma-separated
(`10.0.0.0/8,fd00:1::/48`). Connections from them take no per-client connection permit; together they hold at
most `LIBERTY_MAX_CONNECTIONS` minus `LIBERTY_DIRECT_CONNECTION_RESERVE` (default 1,024), so health probes and
operators that connect directly still get in when the proxies are full. Limit connections per client at the proxy
(nginx `limit_conn`, HAProxy `maxconn` per source): Liberty cannot tell a proxy's clients apart until their
requests arrive. Each request counts as the client the proxy appended to `X-Forwarded-For`: the
rightmost address that is not a listed proxy. The proxy must append to that header (nginx:
`proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`; HAProxy: `option forwardfor`; Caddy and
Traefik do by default). List only proxies: a listed address's header is believed, so a client inside a listed
network could name its own address. The default is empty (nobody's header is believed). Networks wider than /8
(IPv4) or /32 (IPv6), and networks written with host bits set (`10.0.0.5/8`), are refused at startup.

For TLS termination, preserve the original Host and have the proxy **overwrite**
[`X-Forwarded-Proto`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/X-Forwarded-Proto)
with the browser-facing scheme. For nginx at the TLS edge use
`proxy_set_header X-Forwarded-Proto $scheme;` alongside the address configuration above.
With multiple proxies, pass the verified edge scheme through the private hops.
Liberty uses a single `https` value only on requests with a trusted proxy peer and
a valid forwarded client address. This sets Studio provider links, CLI exchange URLs
and the request trace scheme. It cannot change the hostname or downgrade native TLS.
Before entering credentials, check that `/v2026-11-24/auth/providers` on each public
API host returns HTTPS URLs. Linked sign-in uses the configured global host. Keep the upstream HTTP port private.

## Edge CDN Deployment (Cloudflare & Fastly)

Liberty emits edge-safe caching headers directly from the origin so you can place Cloudflare or
Fastly in front of both asset downloads and public GROQ queries without writing custom cache-safety
logic at the edge.

### DNS and proxy layout

Point your public DNS zones at your CDN (or reverse proxy + CDN) and configure Liberty to
recognize both the direct API suffix and the CDN-proxied query suffix, plus the dedicated asset
host and proxy CIDR ranges:

```sh
# Direct API (Studio, writes, authenticated reads) + CDN-cached read host (`<project>.apicdn.example.com`)
export LIBERTY_API_SUFFIXES=api.example.com,apicdn.example.com
# Dedicated asset CDN hostname (`GET /images/…` and `GET /files/…` only)
export LIBERTY_PUBLIC_CDN_URL=https://cdn.example.com
# Trust only your proxy / CDN egress CIDRs so per-client rate limits use X-Forwarded-For safely
export LIBERTY_TRUSTED_PROXIES=10.0.0.0/8
liberty serve
```

- **`api.example.com` and `*.api.example.com`**: route Studio, mutations, listeners, and
  authenticated reads here (bypass edge caching or honor origin `Cache-Control`).
- **`*.apicdn.example.com`**: point `@sanity/client` (`useCdn: true`) here and enable origin
  `Cache-Control` caching in Cloudflare (Cache Rules) or Fastly (default VCL).
- **`cdn.example.com`**: automatically serves only `/images/…` and `/files/…` (see
  [Blob store bucket](#blob-store-bucket)).

### Out-of-the-box caching semantics

- **Asset CDN (`/images/…`, `/files/…`)**:
  - Public assets are content-addressed and served with `Cache-Control: public, max-age=31536000, immutable`
    (1 year immutable) and `Vary: accept` when `auto=format` negotiates WebP/AVIF.
  - Private datasets with [private assets](#private-assets) require a project bearer token and emit
    `Cache-Control: private, no-cache` so shared edges never store protected bytes.
- **GROQ Query Edge Caching (`/v{version}/data/query/{dataset}`)**:
  - **Public anonymous, subdomain-routed, non-CORS `published` `GET`/`HEAD` queries** emit:
    - `Cache-Control: public, max-age=0, s-maxage=60, stale-while-revalidate=3600`
    - `Vary: Accept-Encoding, Authorization, Cookie` (alongside the CORS middleware's
      `Vary: origin, access-control-request-method, access-control-request-headers`)
    - `Cache-Tag` (comma-separated, Cloudflare) and `Surrogate-Key` (space-separated, Fastly/Varnish)
      derived directly from the response's `syncTags` (`s1:<dataset-hash>`).
  - **Fail-closed safety**: any `POST` query, any request carrying `Authorization`, `Cookie`,
    `Origin`, or `X-Sanity-Project-ID`, any private dataset, any non-`published` perspective
    (`raw`, `previewDrafts`, `drafts`, release stacks, or pre-`2025-02-19` API versions whose
    default perspective is `raw`), `cacheMode=noStale`, or `explain` emits
    `Cache-Control: private, no-store` and `Vary: Authorization, Cookie` (plus the CORS
    middleware's `Vary: origin, …`) with **no** `Cache-Tag` or `Surrogate-Key`.

### Required Cloudflare Cache Rule

Cloudflare ignores custom `Vary` headers (including `Vary: Origin`, `Authorization`, `Cookie`, and
`X-Sanity-Project-ID`). While Liberty fails closed with `Cache-Control: private, no-store` for
every credentialed, CORS, and header-routed request, you **must** also configure a Cloudflare Cache
Rule on `*.apicdn.example.com` so those requests bypass Cloudflare's cache lookup entirely and only
anonymous, subdomain-routed, server-side/SSR/edge fetches are eligible for edge caching:

```text
not any(http.request.headers.names[*] in {"authorization" "cookie" "origin" "x-sanity-project-id"})
```

- Set **Cache eligibility** to **Eligible for cache** (respecting origin `Cache-Control`) only when
  the expression above matches; bypass cache for all other requests.
- Never enable shared CDN caching on the bare global host (`api.example.com`) where clients route
  projects via `X-Sanity-Project-ID`.

### Instant edge invalidation via webhooks

Because every cacheable query carries the dataset's stable `s1:` sync tag in both `Cache-Tag` and
`Surrogate-Key`, you can purge stale edge responses immediately on publish without waiting for
`s-maxage` to expire:

1. Create a Liberty webhook on the target dataset (via the Console or Management API) matching
   published changes (for example, filter `!(_id in path("drafts.**"))`) and pointing to a small
   invalidation worker on your edge (such as a Cloudflare Worker or Fastly Compute service) with a
   signing secret.
2. Read the dataset's published sync tag once from a public `GET /v2025-02-19/data/query/<dataset>?query=1`
   response (`syncTags[0]`, e.g. `s1:<16-hex>` — stable across restarts for that `project/dataset`).
3. When the webhook fires, verify the webhook signature and purge that tag at your CDN:

```sh
# Cloudflare Enterprise Cache-Tag purge
curl -fsS -X POST "https://api.cloudflare.com/client/v4/zones/${CF_ZONE_ID}/purge_cache" \
  -H "Authorization: Bearer ${CF_API_TOKEN}" \
  -H "Content-Type: application/json" \
  --data "{\"tags\":[\"${SYNC_TAG}\"]}"

# Fastly Surrogate-Key purge
curl -fsS -X POST "https://api.fastly.com/service/${FASTLY_SERVICE_ID}/purge/${SYNC_TAG}" \
  -H "Fastly-Key: ${FASTLY_API_KEY}"
```

## Blob store bucket

Liberty stores asset bytes in one S3 bucket (`LIBERTY_BLOB_URL=s3://<bucket>?endpoint=…`, credentials in
`LIBERTY_S3_ACCESS_KEY` and `LIBERTY_S3_SECRET_KEY`). At startup the server puts and deletes one empty
object under `blobs/.staging/`: a missing bucket, or a key without write and delete permission, is refused
before the server serves. Set `LIBERTY_PUBLIC_CDN_URL` with it: the base URL clients load assets from
(`https://cdn.example.com`), which every asset document's `url` starts with. The server refuses to start
with only one of the two; with neither, uploads and the asset CDN answer 501.

When `LIBERTY_PUBLIC_CDN_URL` uses a hostname that is not already covered by `LIBERTY_API_SUFFIXES` (such
as `https://cdn.example.com` alongside `LIBERTY_API_SUFFIXES=api.example.com`), Liberty automatically
routes that hostname as a CDN-only host (`GET /images/…` and `GET /files/…`; every other route answers 404).
Set `LIBERTY_CDN_HOSTS` (comma-separated, optional) to add extra CDN-only hostnames (or to route a
subdomain like `cdn.example.com` as CDN-only when `example.com` itself is in `LIBERTY_API_SUFFIXES`).
When `LIBERTY_BLOB_URL` is unset, hosts in `LIBERTY_CDN_HOSTS` still route as CDN-only hosts (answering
501 on `/images/…` and `/files/…`, and 404 on every other route). API hosts also serve `/images/…` and
`/files/…`, so setting `LIBERTY_PUBLIC_CDN_URL=https://api.example.com` works without adding
`api.example.com` to `LIBERTY_CDN_HOSTS`.

Clients upload and fetch through Liberty. Point the CDN hostname at
Liberty or its reverse proxy. Block public access at the bucket and restrict
its policy to the service and authorized operators. Verify a direct anonymous
object read fails. Liberty cannot enforce a provider's public access policy.
Use HTTPS for the bucket endpoint. The `allow_http=true` development exception
requires a literal loopback IP with no proxy or virtual-host rewriting.
Configure bucket encryption at the provider. The S3 adapter also accepts
`server_side_encryption`, `sse_kms_key_id` and `sse_bucket_key_enabled`
where supported. Check the encryption metadata on a real upload.

The startup probe checks only staging writes and deletes. The application also needs
bucket listing, metadata and ranged reads, object copies, multipart uploads and aborts,
and deletion of expired objects. Grant these operations for Liberty's storage and test
[an upload and download](compose/README.md#check-a-deployment) before opening traffic.

Give the bucket one lifecycle rule: **abort incomplete multipart uploads one day after they start**
(`AbortIncompleteMultipartUpload`, `DaysAfterInitiation: 1`, whole bucket). Liberty aborts every upload
that fails or is cancelled, but a process that dies mid-upload, or an abort request that fails, leaves
parts behind that are not objects: no listing shows them, only this rule removes them. Unfinished staging
objects (`blobs/.staging/…`) are objects, and Liberty's own garbage collection removes them.

`bucket-lifecycle.json` is the rule in the `rc` (RustFS client) import format; `cargo xtask setup` applies it
to the dev bucket. For another store, set the same rule through its lifecycle API (on AWS:
`aws s3api put-bucket-lifecycle-configuration`).

### Private assets

**A private dataset still serves images and files publicly by default.** The document
ACL and the asset download policy are separate. To restrict downloads to callers with
a bearer token for the project, configure the dataset before it contains any media.
Keep the bucket private and route requests through Liberty. A public bucket or a
proxy that ignores cache directives bypasses this protection.

1. Keep all API and CDN instances stopped. After migration, create an empty dataset
   with private documents, then opt into private downloads using the same database
   connection as the server.

   ```sh
   liberty seed --project smokelake --dataset production --acl-mode private
   liberty assets access --project smokelake --dataset production --set private
   liberty assets access --project smokelake --dataset production
   ```

2. Check that the last command prints `private`. Import into this existing dataset.
   Repeat the check after import and whenever a dataset is recreated. Use `--set public`
   only when anyone with the URL should be able to download the bytes.
3. Start the servers behind restricted ingress. Verify that a known file and a transformed
   image return 401 without credentials on each API and CDN host. Repeat with an
   `Authorization: Bearer` header for the project and check for 200, the expected content
   and `Cache-Control` containing both `private` and `no-cache` before opening traffic.

The check is project authentication. Document grants do not restrict downloads further.
Studio image tags cannot attach bearer headers, so private previews can fail. Cookies
and signed URLs are unsupported. Never put tokens in URLs.

Treat previously public bytes as disclosed. Stop and restart every serving process
around a policy change to clear its asset index, then purge shared caches. Public
responses allow a year of immutable caching, and no policy change can recall copies
already downloaded.

## Webhook network allowlist

Webhooks reach only public addresses: every address a hook's host resolves to is checked when the hook is
saved and again at each delivery, and a private, loopback or link-local address is refused. The local
operator manages the networks webhooks may reach although they are not public (never over HTTP or MCP;
each change is audited). Each exception applies to every project on the instance.

```sh
liberty hook allow-network add 10.20.0.0/16      # prints the network and `added`
liberty hook allow-network list                  # one CIDR per line
liberty hook allow-network remove 10.20.0.0/16   # prints the network and `removed`
```

- **Allowlisting a private network exposes its responses.** Every project's webhooks may then send to it,
  and each attempt log keeps the start of the response body. Anyone who may read a project's webhooks can
  read those logs.
- A network that holds every address (`0.0.0.0/0`, `::/0`) or every IPv4 address in an IPv6 form
  (`::ffff:0:0/96`, `::/96`, `64:ff9b::/96`, `2002::/16`) is refused. If one was stored before that
  check, `liberty serve` refuses to start and names it: take it out with
  `liberty hook allow-network remove <cidr>`.
- Custom header values are readable by anyone who may read the hook, as in Sanity. Put secrets in the
  signing secret, which is never answered after create.

## Webhook secret keys

Webhook signing secrets and custom header values are stored encrypted (AES-256-GCM, one data key per
value). The key that wraps the data keys lives in a key file you hold, never in the database; the
database records only each key's id and state.
Without a key file, hooks with neither a secret nor custom headers still work, and other hooks are refused.

### Set up the key file

Run this on the operator host as the user `liberty serve` runs as:

```sh
liberty key init --key-file /etc/liberty/keys      # prints: <key id>  -  changed
```

`init` writes the file with one fresh 256-bit key (mode 0600, owned by you) and registers that key as
the instance's active key. Running it again prints `unchanged`. Then give `liberty serve`, `liberty mcp`
and `liberty console` the same file in `LIBERTY_KEY_FILE`. While no key is active yet, the first of them
to start registers the file's last key as the active key, as `init` would, and logs the key ids. Once a key
is active, each one refuses to start when the file's last key is not that key, and the error names the fix.
The file must be a regular file owned by the server's user or root with no group or other permission (a
container secret mount: mode `0400` or `0600`).

When upgrading an existing Liberty installation that predates the key registry,
the migration registers keys in use as retiring. The first start with the existing key file
makes its last key active. `liberty serve` then re-wraps values encrypted under retiring
keys. Hosts that start at once register one key. A host with another key file is refused.

### Rotate

1. `liberty key rotate` (with `LIBERTY_KEY_FILE` set) adds a fresh key to the end of the file and makes
   it the active key. The previous active key becomes retiring and still opens what it sealed. It prints
   `<new key>  <previous key>  changed`.
2. Copy the new file to every host and restart every `serve`, `mcp` and `console` process. A process that
   still has the old file keeps working until it restarts, but its background re-wrap logs that the key
   file is out of date.
3. `liberty serve` re-wraps the values of retiring keys in the background: one batch of 100 hooks a
   second, changing only the wrapped data key, so webhook delivery goes on. `liberty key rewrap`
   does all of it at once and prints any value that does not open. `liberty key list` prints
   `<key id>  <state>  <sealed values>  <changed at>` for every key.
4. Once a retiring key shows 0 sealed values, `liberty key retire --confirm <key id>` retires it. Retiring
   a key that still seals a value is refused. Then remove its line from the key file.

If `rotate` fails after it added the key, run it again: it activates the key it added instead of adding
another. A rotation that would leave out a key still in use (another key file) is refused.

### Back up the key file

Back up the key file whenever it changes, and store it apart from the database backups: a database
backup opens no webhook secret without it, and the key file alone holds no secret. Keep a key's line, or
an old copy of the file, as long as any database backup sealed with that key is kept. After a restore,
`liberty key list` names the keys the file must hold. Never commit the file.

## Backup and restore

Use the [one-shot backup job](compose/backup.md)
for a local or managed PostgreSQL source and S3-compatible bucket. It
automates the copy and integrity checks below. Keep scheduling, write
fencing, key custody and recovery under operator control. If reporting is
enabled, point `LIBERTY_BACKUP_STATUS_FILE` on the Console host at the
job's report. Mount only its dedicated status directory read-only. Instance
administrators see the latest reported state under live telemetry. Verify
the timestamp and rehearse restores independently.

Back up PostgreSQL and the [blob store bucket](#blob-store-bucket) together. Dataset export is for moving
content. It does not replace a database backup, object backup or a secure copy of deployment configuration.
Use this offline procedure for a first deployment and rehearse it before moving the only copy of a site.
For local PostgreSQL, use the [Compose commands](compose/README.md#back-up-and-restore)
in steps 3 and 4.

1. Record the running image digest, database version, public hostnames and configuration. Store the
   secret references and recovery material securely, including the [key file](#back-up-the-key-file). Prepare an independent backup location. Record the
   start time and a known published document, a draft, and the paths and hashes of a file and an image.
2. Block new writes and drain **every** server, importer and separate job process. Keep them stopped until
   the database and bucket copies finish. Read-only traffic at the proxy alone does not stop garbage
   collection or scheduled work.
3. With PostgreSQL 18 tools and the source connection selected through libpq configuration, run
   `pg_dump -Fc -f liberty.dump`. Separately preserve database roles and grants. Copy all bucket keys
   to a fresh backup location. For example, with the AWS CLI configured for the correct endpoint, run
   `aws s3 sync s3://SOURCE s3://EMPTY-BACKUP` for current objects. Preserve bucket settings separately,
   including lifecycle rules, encryption and any required version history. Verify both copies and record
   the recovery point. Keep backups encrypted and off the application host.
4. Restore to a new empty database and a new bucket. Provision the original roles and ownership first.
   With libpq configured for the recovery server, run
   `pg_restore --exit-on-error --dbname=RECOVERY liberty.dump`. Copy the backup objects into the empty
   recovery bucket and verify the keys and byte hashes. Reapply bucket settings. Never run a restore
   rehearsal against the original bucket.
5. Start the same application version with the recovery connections, isolated from production traffic
   and outbound integrations. A backup can restore previously revoked access. Reconcile
   account status, links, roles, tokens and [sessions](#revoke-local-sessions) against
   changes since the backup. Verify deployed workspace manifests, worker health and asset reads. Route test
   hostnames to the recovery instance so the browser cannot accidentally read the original CDN. Compare
   document IDs, revisions, references, drafts, permissions, query results and asset hashes. Edit and
   publish a test document and observe the update from a second session.
6. Record elapsed recovery time and any lost writes. For a real cutover, keep the old writers fenced and
   switch traffic only after verification. Retain the originals. If writes have resumed, reconcile them
   before rolling back to an older copy.

A managed database snapshot or point-in-time recovery can replace the database copy when tested with
the provider. It still needs an object recovery point consistent with that database.

### Long snapshots during backup

Schedule dumps away from large exports and peak writes. A long-lived snapshot on the primary can
prevent vacuum from reclaiming deleted queue entries. Since migration 0122 every node's sweeper empties
drained queue partitions with `TRUNCATE` instead, whatever snapshot is open. A session that has read
the queue itself, such as `pg_dump` with its table locks, still blocks that until it ends, and under
write load this can delay listener updates even without lock waits.
See the [benchmark guidance](../docs/performance.md#benchmarking).

If delivery slows, select the source database via libpq and run this twice in fresh sessions a minute
apart. The checks read statistics only and omit query text, client addresses and document data.

```sh
PGCONNECT_TIMEOUT=5 psql -X -v ON_ERROR_STOP=1 <<'SQL'
BEGIN READ ONLY;
SET LOCAL statement_timeout = '2s';
SET LOCAL lock_timeout = '500ms';
SELECT pid, state, now() - xact_start AS transaction_age,
       age(backend_xmin) AS xmin_age_xids, age(backend_xid) AS xid_age_xids
FROM pg_catalog.pg_stat_activity
WHERE datname = current_database() AND pid <> pg_backend_pid()
  AND (backend_xmin IS NOT NULL OR backend_xid IS NOT NULL)
ORDER BY greatest(age(backend_xmin), age(backend_xid)) DESC LIMIT 10;

SELECT s.relname, s.n_live_tup, s.n_dead_tup, s.last_vacuum, s.last_autovacuum
FROM pg_catalog.pg_stat_user_tables s
JOIN pg_catalog.pg_partition_tree('public.txn_pending') t USING (relid)
WHERE t.isleaf ORDER BY s.relname;
ROLLBACK;
SQL
```

A rising `xmin_age_xids` or `xid_age_xids` on the same PID alongside rising `n_dead_tup` suggests a
cleanup delay. Row counts are estimates. Transaction age can exceed snapshot age, and other roles'
details may be blank. Ask the database operator to check sessions, prepared transactions and
replication slots before acting. Never terminate a session on this evidence alone. Coordinate with
the job owner to reschedule. If a backup is interrupted, keep writers fenced and repeat step 3
for a consistent database and bucket pair.

## Sequencing halted

Every commit is stamped with its dataset's next log sequence number (`seq`) after it commits. The stamping
statement asserts that no transaction is stamped before one it revises, and that it stamps and dequeues
every row it read (`OL900`, migration `0008_write_path.sql`). When that assertion fires, the node stops
stamping that dataset rather than reorder or skip a transaction, and:

- logs one `error` event, "sequencing halted: chain violation (OL900)", with the dataset's row id
  (`dataset`);
- counts the dataset in the `liberty.sequencer.halted` gauge (not 0 needs an operator);
- answers every commit to that dataset with 503 ("its transaction log needs an operator"); reads still answer.

What to do:

1. Find the dataset: `SELECT project_id, name FROM datasets WHERE dataset_id = <dataset>`.
2. Look at what is waiting: `SELECT hint_lsn, txn_id FROM txn_pending WHERE dataset_id = <dataset> ORDER
   BY hint_lsn, txn_id`, and each one's predecessors in `txn_index.prev_revs`. A pending transaction whose
   predecessor is pending behind it is what the assertion refused.
3. Keep the evidence (the event, those rows) for a bug report: the write path's lock order rules this out,
   so it is a bug or a manual edit of the log tables.
4. Restart the node once the rows are understood. Stamping resumes on the next commit or sweep; if the
   assertion fires again, the rows still disagree: do not edit `txn_seq` or `txn_pending` by hand without
   the sequencer's lock (`pg_advisory_xact_lock(liberty_write.seq_lock_class(), <dataset>)`).

## Migrating from Sanity

Export the dataset with Sanity’s CLI, then import the archive with
`liberty import`. Run `liberty import --help` for supported options.

**Check existing dataset visibility.** If you used the stock CLI to create a
private dataset before upgrading, confirm its stored access mode
before writing any content. Older servers could cause the CLI to create a public
dataset even with `--visibility private`. Upgrading leaves existing ACLs unchanged.

**Status.** Documents, drafts, versions and assets import today. Check a local copy of the export
before provisioning storage or writing any data.

```sh
liberty import-check export.tar.gz
```

The check also accepts an extracted directory or NDJSON file. It streams the source using the
default import rules without a database, blob store or outbound requests. It lists skipped
system documents, flags literal CDN URLs and reports cross-dataset references. For each local
image and file it checks the byte count and compares the SHA-1 of the bytes with the export
filename. An unreadable archive, invalid JSON or invalid document ID stops the check with a
nonzero exit code.

Check each export separately before importing. A tar archive may have zero padding
after its end marker. The reader rejects other trailing data, including another export,
even in a separate gzip member. A late failure during import can leave earlier chunks
committed. Keep the source files intact and check them before retrying.

**Resolve blockers first.** The check compares every local `_sanityAsset` pointer in content
with the archive files. Repeated pointers count once. An ordinary asset `_ref` may already
resolve in the target, so the offline check makes no claim about it. If the inventory
reaches its capacity, the check stops with the distinct asset limit and document line.

A completed scan also exits nonzero for missing local files, asset hash mismatches,
remote `_sanityAsset` pointers or unsupported release and variant definitions (`_.releases.*`,
`_.variants.*`). The report gives counts and examples. Restore the original bytes or export
the affected assets again, then repeat the check. A real import can commit `versions.*`
documents without their definitions before reporting failure. Resuming with this version still
leaves those definitions missing.

**Reconcile the source documents.** Pause writes and save an independent inventory from
the source with the same selection as the export. Use an authenticated, uncached
`perspective=raw` query with access to every selected document. Include drafts and
versions as separate IDs. For a full export, the GROQ projection is
`*[!(_id in path("_.**")) && !(_type in ["sanity.imageAsset", "sanity.fileAsset"])]{_id,_type,_rev}`.
Save the results outside the export directory, one JSON object per line. Additional
fields are ignored. Protect both files and the report, which can include document IDs.

```sh
liberty import-check --document-inventory source-documents.ndjson export.tar.gz
```

This checks exact IDs, types and revisions in any order before import rewrites revisions.
Missing, unexpected, changed or duplicate identities fail the check. Exclude system
documents (`_.`) and asset records from the supplied projection. The archive check
handles them separately. If the index exceeds its byte budget, split the export and
inventory into matching smaller selections. You can combine this flag with
`--asset-inventory`. Matching identities cannot establish that the source reader had
full access or that the document bodies were preserved. Verify restored content separately.

**Reconcile the source assets.** Save a complete local inventory from the same dataset,
snapshot and selection as the export. For a full dataset the GROQ projection is
`*[_type in ["sanity.imageAsset", "sanity.fileAsset"]]{_id}`. Supply one JSON object per
line as NDJSON, outside the export directory. Each row must have a canonical image or
file `_id`. Other fields are ignored. A JSON array or the export's `assets.json` map
cannot serve as a source inventory.

```sh
liberty import-check --asset-inventory source-assets.ndjson export.tar.gz
```

This optional comparison requires the exact source IDs, including unreferenced assets.
A file counts as verified only when its full ID matches and its bytes hash to the named
SHA-1. Missing or extra IDs block the check even when totals match. The check stops
on duplicate source IDs, repeated archive files, duplicate metadata keys or a full
comparison index. The index charges each distinct ID and metadata key against one
additional pipeline buffer. For a large source, check smaller matching exports and
inventories. Reports show totals and bounded examples. Correct the reported failures
and repeat until every ID is verified. Preserve export warnings even on a passing run.

Asset metadata is optional. When present, each `assets.json` key must match a file
of the same kind (image or file) by the SHA-1 of its downloaded bytes. The report
lists unmatched keys without printing field contents. Restore the map and files
from the same export before retrying.

The comparison uses original identities before any rehashing. It never follows remote
pointers or literal URLs. Inspect the separate URL count and replace hosted URLs in
content before cutover. Check media decoding and metadata during the actual restore.
With `--rehash-mismatched-assets`, the importer looks up metadata by asset kind
and the SHA-1 of the downloaded bytes. A map entry keyed only by a different
digest in the file name cannot supply those fields. Re-export a mismatched map
and verify the restored fields before cutover. Rehashing updates both restored
asset pointers and plain local `_ref` values that exactly match the old asset ID.
References with `_dataset` or `_projectId` and direct references under `_system`
keep their original `_ref` values.

If two files for one source ID rehash to different IDs, the job stops before writing
content, even with `--allow-failing-assets`. Asset uploads may already have committed.
Keep the correct file for that ID, check the repaired archive, then resume the job.
Run `import-check` with `--asset-inventory` to detect all repeated file IDs. The
importer only tracks rehashed IDs, so it cannot detect every duplicate, including
a pair where one file already matches its name.

**Release inventory.** The offline check compares version IDs with definitions in either
order. A missing definition may already exist in the target. Verify that relationship before
importing. Versions with variant metadata use opaque scope IDs and remain unverified. The
local release planner checks each definition against an empty target and reports unverified
IDs without printing field contents. All release and variant definitions still block native
import. No schedule is created by the check.

**Scheduled releases.** Check the separate scheduled-release count even when the first
unsupported definitions look unrelated. A mixed import through the official CLI can activate
the schedule before all version writes finish. On a fresh local dataset, rehearse with
separate inputs. Complete content, asset and reference writes first. Verify the versions and intended
publication times before importing the scheduled definitions. A schedule can trigger publication,
so keep the rehearsal isolated from production.

A matching hash only covers bytes present in the export. Keep the export warnings and check
the archive against the source inventory for omitted files. The actual import still validates
document writes, media formats, missing asset references and the target dataset. Comparing
a migrated dataset with the hosted one remains a separate step. See
[Compare content after import or restore](#compare-content-after-import-or-restore).

**Which path.** Use `liberty import` (the native path) by default. Use Sanity's own `sanity dataset import`
through `liberty sanity` only when you need hosted's CLI behaviour exactly, or when `liberty import` refuses the
input (for example remote `_sanityAsset` URLs). The CLI can patch references after
creating documents, which changes their update timestamps and revisions.

1. **Export from hosted.** Run `sanity login`, then `sanity dataset export <dataset> <file>.tar.gz` from the Studio
   project (its CLI config names the project id). Keep drafts and assets enabled.
   `--no-drafts` also drops release versions. `--no-assets` omits assets.
   Check export warnings for any files the CLI could not download.
2. **Create the project and restrict document reads.** Run `liberty migrate`, then
   `liberty seed --project <hosted project id> --dataset <name> --acl-mode private` with no `--documents`: it
   creates the missing project and dataset and stops (an empty `--documents` file creates them and then fails).
   Use the hosted project id when URL paths must stay the same.
   `liberty seed` defaults to public and leaves existing modes unchanged. When the project already exists,
   you can let `liberty import` create the dataset. It creates a private dataset by default. Use
   `--acl-mode public` only if anonymous reads are intended.
   For confidential files or images, pre-create the dataset and
   [configure private assets](#private-assets) before importing.
3. **Set the asset host.** An import that holds assets needs `LIBERTY_BLOB_URL` and `LIBERTY_PUBLIC_CDN_URL`
   (the same variables as `serve`); without a blob store it refuses the archive at its first asset. Asset
   documents' `url` starts with the public CDN URL, and the asset id and path stay the export's when the project id
   and dataset name match the hosted ones (step 2). For `@sanity/image-url`, set its `baseUrl` to the same value.
   The report counts literal hosted CDN URLs inside content. Update these
   references separately if the original URLs will stop working.
4. **Import.** Stop writers to the target dataset for the entire migration, including any
   resume. Each document chunk serializes writes to that dataset until it commits. Edits can
   still land between chunks and `--replace` can overwrite them. Keep writers stopped until
   the imported content and assets are verified. Pass the intended mode explicitly, for example
   `liberty import --project <id> --dataset <name> --acl-mode private <archive>`. This checks the mode of
   an existing dataset before writing. Without the flag, the import prints and accepts the existing mode.
   The database comes from
   `LIBERTY_DATABASE_URL`. The source is the `.tar.gz`, its extracted directory, or an NDJSON file. When an
   `_id` already exists the import fails on it unless `--replace` (overwrite) or `--missing` (keep, counted) says
   otherwise. The other options are in `liberty import --help`; the archive limits are `ImportLimits` in
   `crates/liberty-core/src/limits/import.rs`.
5. **Resume.** Use the original project and dataset. Resuming never creates a dataset.
   Run one importer per job. Keep the same options, document stream and original
   `assets.json` together. The checkpoint verifies a SHA-256 digest of the committed
   prefix of prepared documents. It cannot verify the unread suffix or binary contents.
   Run the offline inventory checks again after repairing missing or damaged files.
   An ordinary `--missing` import skips files referenced only by existing documents.
   It cannot repair all missing assets. Compare the restored object digests independently.
   A new upload takes its metadata from the archive being read. If its map is empty or
   absent, no fields carry over from a failed attempt. Already uploaded assets keep their
   stored metadata. To change it, start a fresh migration into an empty dataset.
   Jobs started with older versions may have created public datasets. Resuming without
   `--acl-mode` keeps them public. Passing `--acl-mode private` refuses that resume. Liberty has no
   command to change the mode yet. Start a new import into a new private dataset instead.
   A failure before job creation has no job ID. A killed process may leave no report.
   To find unfinished jobs for the current dataset, substitute its project ID and name
   below. The live view excludes deleted datasets that used the same name.

   ```sql
   SELECT j.job_id, j.created_at, j.chunks, j.documents
   FROM public.import_jobs AS j
   JOIN public.live_datasets AS d USING (dataset_id)
   WHERE d.project_id = '<id>' AND d.name = '<name>'
     AND j.finished_at IS NULL
   ORDER BY j.created_at DESC, j.job_id;
   ```

   Match the job to the original run using its start time and progress. If several jobs
   could match, confirm the job ID from the original output before proceeding.
   Run the original command with `--resume <job>`. Already committed documents retain
   their revisions. For an asset ID mismatch, restore the original matching bytes and
   resume unchanged. Intentionally accepting different bytes requires a new job with
   `--rehash-mismatched-assets`. Prefer an empty private target. Use `--replace` only
   when you intend to overwrite current documents. With rehashing enabled, the first
   pass can store assets before the second pass rejects a changed document prefix.
   A failed resume does not roll back those uploads. Verify the archive before retrying.
6. **Read the report.** It states the access mode and counts documents, system documents skipped, references, assets and failures. `_.`
   system documents are skipped unless `--allow-system-documents`; `_.groups.*` are never written, because Liberty
   derives groups from its roles and memberships: recreate them with `liberty role set` and `liberty member add`.
7. **Point Studio and clients at it.** `cargo xtask dev` serves only its fixed dev project and dataset.
   Follow [Sign in to Studio locally](#sign-in-to-studio-locally) from step 2 using the migrated project
   and dataset. For scripts, set `@sanity/client`'s `apiHost` to the same API origin and create a token
   with `liberty token create`.
8. **Check the result.** With a token and `perspective=raw` on both sides, run the same GROQ query against hosted
   and Liberty and compare the counts: `array::unique(*[]._type)` lists the types, then
   `count(*[_type == "<type>"])` per type counts them (drafts and versions count under `perspective=raw`). Open a few images and
   files in Studio. Native document import preserves supplied `_createdAt` and
   `_updatedAt` values. Expect new `_rev` values from the import transactions.

### Compare content after import or restore

Keep writers paused and obtain independent, complete raw exports with the same scope
and permissions. Prepare each as one uncompressed UTF-8 NDJSON file with one content
object per line. Include drafts and release versions under their original IDs. Exclude
IDs starting with `_.` and the `sanity.imageAsset` and `sanity.fileAsset` types.
Preserve the original JSON when filtering. A tool that rounds numbers or collapses
duplicate keys can destroy evidence before the comparison starts.

Set `LIBERTY_DATABASE_URL` to an approved local PostgreSQL 18 database whose role
can create temporary tables. Protect these files, database logs and temporary storage
as private content. Allow space for the source snapshot, indexes and matching updates.
The command uses one transaction and discards all comparison state. It reads no dataset,
runs no migrations and connects only to the configured database.

```sh
liberty import-compare --source source-content.ndjson --target restored-content.ndjson
```

Both files must be nonempty. Each document needs a valid `_id`, `_type` and `_rev`.
Native import mints a revision, so the comparison ignores only top-level `_rev` after
validation. Each ID must occur exactly once on each side. PostgreSQL compares JSONB
values with exact decimal numbers, independent of line order and object key order.
Duplicate object keys at any depth are refused. Array order, nested revisions,
timestamps and reference rewrites all count. Check any intended transformations
against the import report before retrying. Blank lines are ignored. The reader uses
[`ImportLimits`](../crates/liberty-core/src/limits/import.rs) for the per-line
limit and batch budget. A larger permitted line travels alone.

A match covers only the supplied files. It cannot detect omissions common to both.
Check source inventory, asset bytes and metadata, system records and access separately.
For an exact replay including revisions, use the [shadow rehearsal](#rehearse-shadow-mode-offline).

### Rehearse Shadow Mode offline

Use `liberty shadow verify` to check a local capture before planning a migration. It reads
three NDJSON files and uses temporary tables on PostgreSQL 18. Set `LIBERTY_DATABASE_URL`
to a database approved for this content. The role needs permission to create temporary tables.
Allow space for the document set, indexes and transaction history. Protect the input files
and database storage like the original content.

1. If possible, pause writers and drain pending source events before starting the capture.
   A write can be queryable before its event arrives. Start an unfiltered listener with full
   results and wait for `welcome`. Keep capturing while you take a complete opening export
   with document IDs and revisions. If replay rejects an overlap, restart from a fresh
   capture and export.
2. Use `query=*`, `includeResult=true`, `includePreviousRevision=true` and
   `includeAllVersions=true` with an identity that can read drafts and release
   versions. Convert each named SSE event to one NDJSON record. Set the top-level
   `type` from the `event:` line and preserve every field in `data:`, including
   `eventId`. For example, `event: welcome` with `data: {"listenerName":"all"}`
   becomes `{"type":"welcome","listenerName":"all"}`. Ignore keep-alive comments.
   Start with one welcome and preserve transaction order and complete groups.

   Resume only between complete transactions. Use `enableResume=true` with the
   same identity, project, dataset and listener options. Check that each SSE
   `id:` matches the payload’s `eventId`. On a `welcomeback` record, add
   `requestLastEventId` copied from the actual `Last-Event-ID` header or
   `lastEventId` query parameter sent. It must match the preceding group’s
   final event ID. Never reconstruct the cursor or drop a handshake. If the
   requested cursor was not recorded, a transaction was interrupted, or the
   stream reports a reset, disconnect or error, take a fresh capture and export.
3. Stop source writers, drain complete transaction groups in order and obtain an independent
   final export using the same permissions. Compare it with the replay.

```sh
liberty shadow verify --snapshot base.ndjson --events events.ndjson --compare final.ndjson
```

A successful exit means the replay matched the supplied final documents. If it fails, check
the reported input line and recapture from a known complete snapshot if the stream has a gap.
The command neither connects to the source nor keeps a replica. It cannot prove the caller
could see every document. Verify asset bytes and permissions separately. Keep independent
[backups](#backup-and-restore) and plan a write pause for cutover.

### Run a live continuous mirror (Shadow Mode daemon)

Use `liberty shadow mirror` to maintain a live, one-way read-only replica of any Content Lake
dataset (indefinitely as a warm read/DR replica or as a low-downtime migration path). The mirror
opens the full-dataset SSE listener before streaming the baseline export, reconciles overlaps by
document revision, verifies asset binary SHA-1 digests before storing them in object storage, and
persists documents, transaction log entries, and the opaque `Last-Event-ID` cursor atomically in
PostgreSQL (`public.mirror_state`).

While a dataset is mirrored, Liberty enforces read-only replica protection at the database layer:
external mutations, actions, asset uploads, and comment writes are rejected (`403`), and webhook
enqueuing and scheduled release publishing skip the replica automatically.

1. **Create the target project and dataset.** Ensure the database is migrated and the target
   dataset exists (with the intended ACL mode and `LIBERTY_BLOB_URL` / `LIBERTY_PUBLIC_CDN_URL`
   when mirroring assets).
2. **Start the mirror daemon.** Supply the source bearer token via `LIBERTY_MIRROR_SOURCE_TOKEN`
   (never stored in the database, never passed on the command line, and sent only to `--source-url`'s
   exact origin). Outbound connections require HTTPS and block private, link-local, metadata, and
   loopback addresses; redirects (`3xx`) are always refused. Pass `--allow-loopback` only for local
   testing against loopback servers.

```sh
export LIBERTY_DATABASE_URL="postgres://..."
export LIBERTY_BLOB_URL="s3://..."
export LIBERTY_PUBLIC_CDN_URL="https://cdn.target.example.org"
export LIBERTY_MIRROR_SOURCE_TOKEN="<source-read-token>"

liberty shadow mirror \
  --project <project-id> \
  --dataset <target-dataset> \
  --source-url https://source.example.org \
  --source-cdn-url https://cdn.source.example.org \
  --source-dataset <source-dataset>
```

- Pass `--once` to bootstrap or catch up from the saved cursor until idle and exit cleanly
  (`state = paused`).
- Pass `--skip-assets` to replicate documents only without downloading asset binaries.
- On transient network drops the daemon reconnects with exponential backoff using `Last-Event-ID`
  and requires `welcomeback`. If the source answers `welcome`, `reset`, or `channelError`, or if a
  revision gap or asset hash mismatch occurs, the mirror fails closed (`state = failed`) and refuses
  restart until an operator runs with `--rebaseline` to wipe and rebuild the replica from a fresh
  baseline.
- Send `SIGINT` or `SIGTERM` to finish the active transaction group, mark the mirror `paused`, and
  exit `0`.

3. **Monitor mirror status.** Inspect replication state, synced counts, cursor presence, last sync
   timestamp, and any redacted failure category from the CLI or in the Admin Console's project
   **Datasets** and **Overview** views (both use the shared `dataset.mirror.status` management
   command):

```sh
liberty shadow status --project <project-id> --dataset <target-dataset>
```

4. **Promote to writable (optional cutover).** A mirrored dataset can stay in continuous read-only
   mirror mode indefinitely. When cutting over to make the target authoritative, pause source
   writers, let the mirror drain, stop the daemon, and explicitly promote via the CLI or the Admin
   Console's confirmation-gated **Promote to writable** action (`dataset.mirror.promote`):

```sh
liberty shadow promote \
  --project <project-id> \
  --dataset <target-dataset> \
  --confirm <project-id>/<target-dataset>
```

Promotion atomically deletes `public.mirror_state` under an exclusive dataset lock, unlocking
production writes, webhooks, and scheduled releases. If the mirror is in `failed` state, promotion
refuses unless `--force` is passed explicitly.

### Fork a dataset (instant HEAD or time-travel)

Document revision history is enabled for every dataset by default. Without a
finite retention policy, revisions are retained indefinitely. This history
is independent of usage metrics and does not replace database backups.

Use `liberty dataset fork` (or the **Fork** action in the Admin Console's project **Datasets**
view, both backed by `dataset.fork`) to clone any live dataset into a new writable dataset within
the same project. Asset blobs are shared per project with zero byte copies, asset document CDN URLs
are rewritten to the target dataset, and omitting `--acl-mode` inherits the source dataset's ACL
mode and asset access policy. Forking a mirrored dataset produces a normal writable dataset.

```sh
# Instant HEAD fork (inherits source ACL mode)
liberty dataset fork <project-id> production staging

# Override visibility explicitly
liberty dataset fork <project-id> production preview --acl-mode private

# Time-travel fork at an exact UTC RFC 3339 timestamp or sequenced transaction id
liberty dataset fork <project-id> production recovery --at-time 2026-12-20T00:00:00Z
liberty dataset fork <project-id> production recovery --at-revision <txn-id>
```

Time-travel forks fail closed if the requested timestamp or revision has been pruned by dataset
history retention or does not exist in the source dataset's sequenced log.
