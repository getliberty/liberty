# Try GROQ in the local Console

Start in a checkout with the [pinned Rust toolchain](../../rust-toolchain.toml),
Docker running with Compose, Node.js 26, the [pinned pnpm](../../apps/console/package.json)
and [mkcert](https://github.com/FiloSottile/mkcert). On Linux x86_64, install NASM,
pkg-config and build-essential. Run `mkcert -install` once to trust the local
certificate authority. Leave `LIBERTY_TEST_DATABASE_URL` unset.

From the repository root, run

```sh
cargo xtask dev --demo
```

The first run downloads dependencies and the PostgreSQL image and builds the
server. The command starts the Console on loopback with a temporary database.
It uses the checkout's test PostgreSQL and creates a local development password
if needed. It doesn't require a hosted Sanity project, Studio or object storage.

1. Open the printed HTTPS URL. The default is [the local Console](https://127.0.0.1:5173/console/).
2. Sign in with the email and random password from the private file named in
   the terminal. Keep this file private. The account has administrator access.
3. Choose **Projects**, open the project and select **GROQ**. Choose the private
   dataset and the **Published** perspective.
4. Paste this query and choose **Run query**.

```groq
*[_type == "post"] | order(publishedAt desc) {
  title,
  "author": author->name
}
```

You should see three posts. The first is **The quiet hike home** by Mira Vos.
The [sample documents](seed/demo.ndjson) store references to two authors.
Change the filter to `_type == "post" && author->name == "Mira Vos"` to get
two posts. Expand **SQL pushdown** to inspect what PostgreSQL executed.

Press **Ctrl+C** to stop both listeners, delete the login file and drop the
temporary database. Each new run starts with the same five sample documents.
The checkout's test PostgreSQL stays available for other tests. Once no tests
or other demos are using it, `cargo xtask testdb down` removes that service
and its test volumes.

For an empty dataset use [Console development mode](../../apps/console/README.md#run-locally).
See [startup troubleshooting](../../apps/console/README.md#if-startup-or-sign-in-fails)
for port, certificate and login issues.
