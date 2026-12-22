# Use a managed PostgreSQL

Provision a dedicated UTF-8 PostgreSQL 18 database and an application role
that owns it. Use a direct database endpoint for migrations and persistent
sessions. Transaction pooling cannot preserve the session used for
`LISTEN` notifications. Set `LIBERTY_DATABASE_URL` to the provider's connection URL with
percent-encoded credentials and `sslmode=verify-full`. If the provider requires
a private CA, mount its PEM read-only into both containers and specify the
container path with `sslrootcert` in the URL. The non-root container user
must be able to read it.

Before deploying, connect with `psql` as the application role over the same
verified endpoint. Check the server version, encoding and available LZ4
compression used by the document and transaction tables.

```sql
SHOW server_version;
SHOW server_encoding;
BEGIN;
CREATE TEMP TABLE compression_check (payload text COMPRESSION lz4);
ROLLBACK;
```

Require PostgreSQL 18, UTF8 and a successful table creation. Rehearse the
full migration on an empty database with equivalent privileges.

Inject the image reference, database URL, [bucket](README.md#store-uploads-in-s3) and
hostname settings as exported environment variables through your secret manager. Run the migration
once per deployment. Start the server only after the migration succeeds.

```sh
(
  set -eu
  : "${LIBERTY_IMAGE:?missing image}" "${LIBERTY_DATABASE_URL:?missing database URL}"
  : "${LIBERTY_API_SUFFIXES:?missing API suffix}" "${LIBERTY_PUBLIC_CDN_URL:?missing CDN URL}"
  : "${LIBERTY_BLOB_URL:?missing bucket}" "${LIBERTY_S3_ACCESS_KEY:?missing S3 access key}"
  : "${LIBERTY_S3_SECRET_KEY:?missing S3 secret key}"
  docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges \
    -e LIBERTY_DATABASE_URL -e LIBERTY_DB_MAX_CONNECTIONS "$LIBERTY_IMAGE" migrate &&
  docker run -d --name liberty --restart unless-stopped --stop-timeout 30 \
    --read-only --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /tmp:rw,noexec,nosuid,nodev,mode=1777 -p 127.0.0.1:7350:7350 \
    -e LIBERTY_DATABASE_URL -e LIBERTY_DB_MAX_CONNECTIONS -e LIBERTY_API_SUFFIXES \
    -e LIBERTY_BLOB_URL -e LIBERTY_PUBLIC_CDN_URL \
    -e LIBERTY_S3_ACCESS_KEY -e LIBERTY_S3_SECRET_KEY \
    -e LIBERTY_CORS_ORIGINS -e LIBERTY_TRUSTED_PROXIES \
    "$LIBERTY_IMAGE" serve
)
```

Put an HTTPS proxy [in front of port 7350](README.md#your-own-proxy).

## Budget PostgreSQL connections

Allow for [all three pools per server](../../crates/liberty-server/src/database.rs).
The default ceiling is 44 connections, and 20 more for the Console. Check the startup log for
`database connections this node opens at most`. Multiply by the maximum
number of simultaneous servers and leave room for migrations, imports,
administration and the provider's reserved connections. Compare with both
the database and role limits. If needed, set `LIBERTY_DB_MAX_CONNECTIONS`
in the Compose environment or export it for the managed recipe. This adjusts
the read pool only. Keep room in that pool for exports and the long-lived
`LISTEN` session.
