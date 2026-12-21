# Run Liberty on one host

Choose [local PostgreSQL with Compose](#local-postgresql-with-compose) or
[managed PostgreSQL](#managed-postgresql). Both use the same Linux image, a
private external S3-compatible bucket and a reverse proxy on the host. A
deployment needs Docker and curl. The local database recipe also needs Docker
Compose v2 or newer with `up --wait` support.

## Use a published image

For a published release, find the `LIBERTY_IMAGE=ghcr.io/…@sha256:…` line
in the release notes or the successful tag workflow summary. Copy the whole
line into `deploy/compose/.env` when configuring Compose below. The digest
selects the same release for both `migrate` and `server` on Linux amd64 or
arm64. For a shell check, paste the same assignment into your terminal and run

```sh
docker pull "$LIBERTY_IMAGE"
docker run --rm --network none "$LIBERTY_IMAGE" --version
```

Check the output against the release version. A Git tag such as
`v0.1.0-alpha.1` maps to the image tag `0.1.0-alpha.1` and leaves `latest`
unchanged. [Configure storage and routing](#configure-storage-and-routing)
once you have the image. If no image is available, build one below.

## Package the image

To package a checkout, use a native Debian 13 Linux builder matching the
deployment architecture, with rustup, build-essential, pkg-config, NASM,
Git and Docker Buildx installed. Start at the repository root on a clean,
fixed revision. The workspace pins Rust and resolves SQL queries offline.
The Docker build receives the staged Linux executable and the license and
third-party notices from the same checkout. The image keeps those files
under `/usr/share/doc/liberty/`.

```sh
(
  set -eu
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) arch=amd64 ;;
    Linux-aarch64) arch=arm64 ;;
    *) echo "Use a Linux amd64 or arm64 builder" >&2; exit 1 ;;
  esac
  rustup toolchain install
  cargo build --locked --profile dist --target-dir target -p liberty-server --bin liberty
  stage=$(mktemp -d)
  trap 'rm -rf "$stage"' EXIT
  deploy/image/stage-notices.sh "$stage"
  install -Dm0555 target/dist/liberty "$stage/dist/$arch/liberty"
  image="liberty:$(git rev-parse HEAD)"
  docker buildx build --platform "linux/$arch" --load -t "$image" \
    -f deploy/image/Dockerfile "$stage"
  docker run --rm --network none "$image" --version
  printf 'LIBERTY_IMAGE=%s\n' "$image"
)
```

For a prebuilt GNU/Linux artifact, stage the verified binary in place of
`target/dist/liberty` using the matching tagged checkout. Keep the
`notices-<architecture>/` directory with standalone binary downloads.
A macOS executable cannot run in the Linux container.
The local image tag works on this Docker host. For other hosts distribute
the image through your registry and deploy by digest. Record the source
revision and image digest. The Dockerfile pins the Debian base by digest.
Package updates can still change a rebuild, so retain the deployed image.

## Configure storage and routing

- Follow [the bucket setup](../README.md#blob-store-bucket), including its
  lifecycle rule. Set `LIBERTY_BLOB_URL` to the S3 bucket and HTTPS endpoint,
  and provide bucket-scoped `LIBERTY_S3_ACCESS_KEY` and
  `LIBERTY_S3_SECRET_KEY` separately. Set `LIBERTY_PUBLIC_CDN_URL` to the
  public asset URL served by Liberty.
- Configure [HTTP/2 and TLS](../README.md#http2-for-studio) at the proxy.
  Forward the API suffix in `LIBERTY_API_SUFFIXES`, project subdomains and
  the CDN hostname to `127.0.0.1:7350`, preserving Host. Configure
  [trusted proxy addresses](../README.md#behind-a-reverse-proxy) as seen from
  the container. For Studio, set `LIBERTY_CORS_ORIGINS` to an explicit
  project and origin list as shown in [the example](.env.example).
- Restrict Docker access to operators allowed to read credentials. Keep
  production secrets out of version control, shell history and build contexts.

### Budget PostgreSQL connections

Allow for [all three pools per server](../../crates/liberty-server/src/database.rs).
The default ceiling is 44 connections. Check the startup log for
`database connections this node opens at most`. Multiply by the maximum
number of simultaneous servers and leave room for migrations, imports,
administration and the provider's reserved connections. Compare with both
the database and role limits. If needed, set `LIBERTY_DB_MAX_CONNECTIONS`
in the Compose environment or export it for the managed recipe. This adjusts
the read pool only. Keep room in that pool for exports and the long-lived
`LISTEN` session.

## Local PostgreSQL with Compose

Keep the Compose project name in `compose.yaml` distinct from the development
stack on the same Docker host. Check for overrides from `COMPOSE_PROJECT_NAME`
or `-p`. The project name selects the database volume and network.

If you already ran a deployment under the development project name, stop
before starting either stack. Identify the existing database volume and
[back up the database and bucket](../README.md#backup-and-restore). Restore
to an isolated deployment and verify the data before switching traffic.
Changing the project name alone starts a new empty volume.

From `deploy/compose`, run `umask 077` and copy `.env.example` to a new
`.env`. Fill in the image and settings above. Generate two independent
passwords using `openssl rand -hex 32` twice. `POSTGRES_PASSWORD` belongs to
the PostgreSQL cluster administrator. Compose embeds `LIBERTY_PG_PASSWORD`
directly into the application URL, so keep it URL-safe. Compose constructs
`LIBERTY_DATABASE_URL` internally.

```sh
docker compose config --quiet
docker compose up -d
docker compose ps --all
```

On an empty volume, PostgreSQL 18 runs `init.sql` once to create the database
and its non-superuser owner. Changing environment values later does not rotate
database credentials. The one-shot `migrate` service must exit successfully
before `server` starts. Inspect `docker compose logs migrate` if startup stalls.
Use `--quiet` when validating configuration to avoid printing secrets.

### Back up and restore with Compose

The optional [backup job](backup.yaml) runs separately from the application.
It handles step 3 of the [offline recovery procedure](../README.md#backup-and-restore)
for both local and managed PostgreSQL. It copies the entire database and
current objects in a dedicated Liberty bucket. It never starts or stops
application services, runs migrations, or restores data.

#### Prepare the job

Use Docker Compose with inline Dockerfile support (2.17 or newer) and Buildx.
Prepare a private, encrypted staging filesystem. For filesystem-only backups,
mount it off-host. It must support
file locks, Linux filenames, atomic rename and a full copy per run. Staging
relies on storage encryption. It writes ordinary files, including sensitive
account and session data. Keep credentials, deployment configuration and
[recovery keys](../README.md#back-up-the-key-file) outside this filesystem.

Create a private job environment file outside the checkout. For example,
use `/etc/liberty/backup.env` with these settings, replacing the example
values. The job runs as the specified non-root user and group.

```dotenv
BACKUP_UID=1001
BACKUP_GID=1001
BACKUP_NETWORK=liberty-deploy_default
BACKUP_BUCKET=example-bucket
BACKUP_CONFIG=/etc/liberty/backup-source
BACKUP_ROOT=/mnt/encrypted/liberty
# Optional status handoff
BACKUP_STATUS_DIR=/var/lib/liberty/backup-status
LIBERTY_BACKUP_STATUS_FILE=/status/backup.json
```

Choose the existing Docker network that can reach both sources. For local
PostgreSQL this is the deployment's default network. The database port
stays private. Ensure the job user can write the destination and status
directories and read the configuration directory. Create an empty
`.liberty-target` marker **on the mounted destination** once. The job
refuses to create missing host directories or proceed without the marker.

In `BACKUP_CONFIG`, install these files readable only by the job user.
The job mounts this directory read-only at `/credentials`.

* `pg_service.conf` selects the source through libpq. For the supplied
  Compose deployment use the following service. For managed PostgreSQL use
  the provider's direct database host, port, user and database, with
  `sslmode=verify-full` and `sslrootcert=/credentials/provider-ca.pem`.
  Grant the backup account access to all application tables and sequences.
* `pgpass` contains the matching PostgreSQL password entry, for example
  `postgres:5432:liberty:liberty:PASSWORD`. Use mode 0600.
* `rclone.conf` defines a read-only S3 remote named `source`. Use a scoped
  credential with permission to list the entire bucket and read its objects.
  Set provider, an explicit HTTPS endpoint, region and addressing style for your store.

```ini
# pg_service.conf
[source]
host=postgres
port=5432
dbname=liberty
user=liberty
connect_timeout=10
```

```ini
# rclone.conf
[source]
type = s3
provider = Other
endpoint = https://s3.example.com
region = us-east-1
access_key_id = REPLACE
secret_access_key = REPLACE
```

From `deploy/compose`, validate and build before the maintenance window.
Use a clean shell because exported variables override the job file.

```sh
backup_compose() {
  docker compose --env-file /etc/liberty/backup.env -f backup.yaml "$@"
}
backup_compose config --quiet
backup_compose build --pull
```

#### Encrypted S3 destination

For off-site storage, use an empty private bucket dedicated to this
installation. Keep the application and source credentials out of that bucket.
Configure a different account and failure domain where possible. Deny
unencrypted transport and public access at both buckets. Use the provider's
server-side encryption in addition to restic's client-side encryption.

Set these non-secret values in the backup job environment file. Omit both
for filesystem-only backups. The source remains `BACKUP_BUCKET`.

```dotenv
BACKUP_REPOSITORY=s3:https://s3.example.com/liberty-recovery/production
BACKUP_REGION=us-east-1
```

The [restic S3 backend](https://restic.readthedocs.io/en/stable/030_preparing_a_new_repo.html#amazon-s3)
uses the provider's HTTPS endpoint, a different bucket name and an optional
prefix. Use simple directory names containing letters, digits, underscores
or hyphens. To trust a private CA, mount its PEM bundle inside the credential
directory and pass `-e SSL_CERT_FILE=/credentials/ca.pem` before the service
name in each Compose run. Include the trust roots for **both** S3 endpoints.

Provision three single-value files under `BACKUP_CONFIG` via your secret
manager, each mode 0600. Never put secrets in the repository URL.

- `destination-access-key` and `destination-secret-key` identify a dedicated
  backup principal. Scope it to the repository. Allow listing, reading,
  writing, multipart uploads and lock removal. Use separate maintenance
  credentials for deleting snapshot and pack data.
- `restic-password` holds a unique random repository password. Keep a second
  copy in an independent recovery vault. Losing it can make every snapshot
  unrecoverable. Save the repository location and encryption keys separately
  from the backup host.

Run `backup_compose run --rm -T backup init` **once**. An ordinary backup
never initializes a missing repository. Confirm your operator can read
the repository from a recovery machine before relying on it.

#### Create and check a recovery point

Complete steps 1 and 2 of the [offline recovery procedure](../README.md#backup-and-restore).
For local Compose, use the original deployment options with
`docker compose stop server` after draining traffic. Keep PostgreSQL up.
Fence every other writer, including Console, importers, workers, scheduled
jobs and external bucket writers. The `writers-fenced` argument is your
confirmation. The job cannot enforce this across processes or hosts.

Run the command for your destination. An S3 job refuses to silently fall
back to the filesystem if the repository configuration disappears.

```sh
# Encrypted S3
backup_compose run --rm -T backup s3-writers-fenced
```

```sh
# Filesystem only
backup_compose run --rm -T backup writers-fenced
```

For filesystem backups, record the printed ID and set `BACKUP_DIR` to that directory
under `BACKUP_ROOT`. Each directory contains `liberty.dump`, `objects/`,
a manifest, the original asset hashes from PostgreSQL and `SHA256SUMS`.
The job downloads objects twice to compare the copied bytes, checks stored
originals against the database, reads the dump through `pg_restore` without
connecting to a target, and rehashes the files before publishing the directory.
Budget for the second download. Bucket settings, versions, database roles
and external secret material require separate preservation.

Recheck an existing local directory by ID. This checks for missing, altered and
unexpected files. Protect completed backups independently against tampering,
for example with immutable storage snapshots. Local checksums detect damage
but provide no authentication against an attacker able to rewrite both files.

```sh
backup_compose run --rm -T backup verify "${BACKUP_ID:?set the completed backup ID}"
```

Treat errors and `.partial-*` directories as failed backups. Keep writers
fenced, investigate, and retry into a fresh directory. Resume writers
explicitly after success. Remove failed staging files only after review.

#### Verify S3 snapshots and manage retention

For S3 backups, record the snapshot ID from the successful run. Restic
compresses the uncompressed PostgreSQL archive and deduplicates content
across snapshots. Each run still reads all source objects twice and stages a
full backup. An index and metadata check runs before the job removes its
own staging directory and reports success. A failed transfer can leave a
partial snapshot. Do not recover from a snapshot solely because it is newest.

```sh
backup_compose run --rm -T backup snapshots
backup_compose run --rm -T backup check
backup_compose run --rm -T backup extract "${SNAPSHOT_ID:?select a successful snapshot}"
```

`check` reads every stored pack and can incur substantial egress costs.
`extract` restores into a new staging directory, verifies the restored bytes
and runs the same archive checks as a filesystem backup. Record the printed
local ID and continue with the isolated recovery procedure below. Extraction
does not write to PostgreSQL or the application bucket.

Keep the job and retention on one scheduler per installation. For example,
run a daily maintenance workflow at 02:00 UTC with a drain step, the chosen
backup command and a resume step gated on success. Run a full `check` weekly
outside the write fence and a restore drill monthly. Monitor scheduler
failures independently of the Console status file.

For S3 retention, preview keeping the most recent 30 snapshots across all
staging paths. Review the selected IDs, confirm a retained recovery point
has passed a restore drill, and obtain maintenance credentials before
applying. Run these commands separately with no intervening backup.

```sh
backup_compose run --rm -T backup retention 30
```

```sh
backup_compose run --rm -T backup apply-retention 30
```

The second command deletes snapshots and prunes unreferenced data.
Never expire individual repository files with a bucket lifecycle rule.
Keep an independently protected copy for deletion resistance. A blanket
object retention lock on the active repository can block lock cleanup or
pruning. See [restic retention](https://restic.readthedocs.io/en/stable/060_forget.html).

For Console status, mount only `BACKUP_STATUS_DIR` read-only in the Console
at `/status` and set the Console's `LIBERTY_BACKUP_STATUS_FILE` to the same
path. Use the same UID or equivalent filesystem permissions. The job replaces
the status file atomically with state and timestamps. Mount the directory
so the reader sees replacements. Omit both optional variables to disable
reporting. A crash can leave a running status, and a failure before job startup
can leave the previous report. Monitor the scheduler independently.

#### Restore to a new Compose project

For recovery, prepare a separate environment file outside the checkout
with the original image, fresh database passwords and credentials scoped
to a **new recovery bucket**. Set `RECOVERY_ENV` to its absolute path.
Use a clean shell without source deployment variables, which override the
file. Set `BACKUP_DIR` to the verified backup directory. Use a new Compose
project on an isolated host with port 7350 free. Keep outbound integrations
blocked. From `deploy/compose`, record the generated project name and
use it for all recovery commands. The example assumes the stock owner
and grants. If you added roles, provision them after starting PostgreSQL
and before restoring the archive.

```sh
recovery_id=$(openssl rand -hex 8)
recovery_project="liberty-recovery-${recovery_id:?missing recovery ID}"
printf 'Recovery project %s\n' "$recovery_project"
recovery_compose() {
  docker compose -p "${recovery_project:?missing recovery project}" \
    --env-file "${RECOVERY_ENV:?set the recovery environment file}" "$@"
}
(
  set -eu
  : "${BACKUP_DIR:?set the backup directory}"
  recovery_compose config --quiet
  recovery_compose up -d --wait postgres
  recovery_compose exec -T postgres pg_restore --exit-on-error \
    -U liberty -d liberty < "$BACKUP_DIR/liberty.dump"
)
```

Starting only `postgres` lets `init.sql` provision the owner and empty database
before any migration. If restore fails, investigate and start over on a fresh
volume. After a successful restore, copy the objects, verify their hashes
and reapply the bucket settings. Only then run `recovery_compose up -d` in
the same shell and complete the [recovery checks](../README.md#backup-and-restore).

## Managed PostgreSQL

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

Inject the image reference, database URL and storage and routing settings
above as exported environment variables through your secret manager. Run the migration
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

## Verify and upgrade

After startup, run `curl --fail http://127.0.0.1:7350/health`. The server
checks its schema and bucket before listening. The HTTP probe reports
liveness only. Monitor PostgreSQL and S3 separately.

Before admitting traffic, exercise an isolated test project through the
intended proxy. Verify that an authorized reader can fetch a private
document and that an anonymous request cannot retrieve it.
Upload a file and an image, download the originals and compare their byte
hashes. Check [private downloads](../README.md#private-assets) if enabled.
Keep a second client subscribed while publishing an edit. Confirm it receives
the update and refetches the new revision. Repeat after upgrades and restores.

Schedule downtime before upgrading. For upgrades across migration 0109,
the recent edits index
blocks document writes while it builds. Rehearse on a representative copy
to size the window and check disk and WAL headroom.

Stop the old API with `docker compose stop server`
or, for the managed recipe, `docker stop liberty && docker rm liberty`.
[Back up the database and bucket](../README.md#backup-and-restore) while
all writers remain stopped. Update the image reference and repeat the corresponding deployment steps.
Verify migration completion and server health before restoring traffic.
Preserve the PostgreSQL data volume across deployments.
