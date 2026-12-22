# Run Liberty with Docker

You don't need to clone the repository. Pick the setup that fits:

| You want to | Use |
| --- | --- |
| Try Liberty on your computer | [The local demo](../quickstart/README.md), one command |
| Run it on a server, HTTPS included | [Your own server](#your-own-server), with Caddy |
| Put it behind a proxy you already run | [Your own proxy](#your-own-proxy) |
| Deploy from a dashboard | [Coolify](#coolify) |
| Use a hosted database | [Managed PostgreSQL](managed-postgres.md) |
| Run unreleased code | [Build the image](../image/README.md) |

Each setup runs the same image, `ghcr.io/getliberty/liberty`, for Linux amd64 and
arm64. The tag `0.1` follows fixes, `0.1.0` stays on one release and `latest` is the
newest release, which before 1.0 may contain breaking changes.

## Your own server

You need a Linux server with Docker Compose v2, ports 80 and 443 open, and two DNS
records that point to it: `api.example.com` and `*.api.example.com`. Liberty serves
each project on its own subdomain, like Sanity does.

1. Download the files and generate a database password.

   ```sh
   mkdir liberty && cd liberty
   base=https://raw.githubusercontent.com/getliberty/liberty/main/deploy/compose
   curl -fsSLO "$base/compose.yaml" -O "$base/caddy.yaml"
   curl -fsSL "$base/.env.example" -o .env
   chmod 600 .env
   sed -i "s/^LIBERTY_PG_PASSWORD=.*/LIBERTY_PG_PASSWORD=$(openssl rand -hex 32)/" .env
   ```

2. In `.env`, replace `api.example.com` with your hostname. Then start Liberty.

   ```sh
   docker compose up -d --wait
   ```

3. [Create your account and first project](#create-an-account-and-a-project).

Caddy requests and renews the certificates. PostgreSQL has no public port, and its data
and your uploads are kept in Docker volumes.

## Your own proxy

Follow the steps above without `caddy.yaml`, and remove the `COMPOSE_FILE` and
`LIBERTY_HOSTS` lines from `.env`. Liberty then listens on `127.0.0.1:7350` for the
proxy on the same host. Set `LIBERTY_PORT` for another port.

Forward `api.example.com` and `*.api.example.com`, keep the original `Host` header, and
serve HTTP/2 to browsers: [Studio needs it](../README.md#http2-for-studio). The
[proxy guide](../README.md#behind-a-reverse-proxy) lists the headers to set.

## Coolify

1. Create a resource with **Docker Compose Empty** and paste
   [`coolify.yaml`](coolify.yaml). Coolify generates the database passwords.
2. Under **Environment Variables**, set `LIBERTY_API_SUFFIXES` to `api.example.com` and
   `LIBERTY_PUBLIC_CDN_URL` to `https://api.example.com`.
3. Give the **server** service the domain `https://api.example.com:7350`. The port tells
   Coolify where to send traffic. Visitors use the normal HTTPS port.
4. Deploy. Then open a terminal on the server container and
   [create your account and first project](#create-an-account-and-a-project), using
   `/liberty` in place of `docker compose exec server /liberty`.
5. Add `https://<project>.api.example.com:7350` as another domain of the same service.

## Create an account and a project

```sh
docker compose exec server /liberty user create --id ann --name "Ann" --email ann@example.com
docker compose exec server /liberty admin bootstrap --user ann
docker compose exec server /liberty project create --organization default --name "Docs"
```

The first command asks for a password. The last one prints the project ID. Use it to make
yourself the project's administrator:

```sh
docker compose exec server /liberty member add --project <project> --user ann --role administrator
```

If you use Caddy, add `<project>.api.example.com` to `LIBERTY_HOSTS` in `.env`. To use a
deployed Studio, also set `LIBERTY_CORS_ORIGINS=<project>=https://studio.example.com`.
Studio on `http://localhost:3333` already works. Apply the changes with
`docker compose up -d`.

Point your Studio at the server:

```ts
export default defineConfig({
  projectId: "<project>",
  dataset: "production",
  apiHost: "https://api.example.com",
  // ...
});
```

To bring your content along, [import it from Sanity](../README.md#migrating-from-sanity).

## Store uploads in S3

Uploads are kept in a Docker volume, which is the simplest choice for one server. Use a
bucket if you run several servers, want the [scheduled backup job](backup.md), or expect
more files than the server's disk holds. Create a private bucket and set these in `.env`:

```sh
LIBERTY_BLOB_URL=s3://<bucket>?endpoint=<endpoint>&region=<region>
LIBERTY_S3_ACCESS_KEY=<access key>
LIBERTY_S3_SECRET_KEY=<secret key>
```

| Provider | Endpoint | Region |
| --- | --- | --- |
| AWS S3 | `https://s3.<region>.amazonaws.com` | the bucket's region |
| Cloudflare R2 | `https://<account>.r2.cloudflarestorage.com` | `auto` |
| Your own RustFS, MinIO or Garage | its HTTPS address | the region it is configured with |

Liberty refuses a plain HTTP endpoint on another host, so give a self-hosted store a
certificate. Follow the [bucket guide](../README.md#blob-store-bucket) for permissions and
the lifecycle rule. Changing this setting does not move existing uploads.

## Metrics

Add `metrics.yaml` for a Prometheus that keeps the usage history shown in the Console:

```sh
curl -fsSLO "https://raw.githubusercontent.com/getliberty/liberty/main/deploy/compose/metrics.yaml"
```

In `.env`, add it to `COMPOSE_FILE` and tell Liberty where to send its metrics. Then run
`docker compose up -d`.

```sh
COMPOSE_FILE=compose.yaml:caddy.yaml:metrics.yaml
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://prometheus:9090/api/v1/otlp/v1/metrics
```

Prometheus listens on `127.0.0.1:19090`. The [metrics guide](metrics.md) covers the Console
and existing backends.

## Back up and restore

These commands copy the database and the uploads volume. Stopping the server keeps the two
consistent. If your uploads are in a bucket, use the [backup job](backup.md) instead.

```sh
docker compose stop server
docker compose exec -T postgres pg_dump -U postgres -Fc liberty > liberty.dump
docker compose run --rm --no-deps -T --entrypoint tar server -C /var/lib/liberty -cf - . > assets.tar
docker compose start server
```

Store both files on another machine, together with `.env`. To restore, put them in a new
directory next to the Compose files. The volumes must be empty:

```sh
docker compose up -d --wait postgres
docker compose exec -T postgres pg_restore --exit-on-error -U liberty -d liberty < liberty.dump
docker compose run --rm --no-deps -T --entrypoint tar server -C /var/lib/liberty -xf - < assets.tar
docker compose up -d --wait
```

Rehearse this once before you rely on it. The [recovery checklist](../README.md#backup-and-restore)
lists what else to keep and verify.

## Upgrade

Read the [changelog](../../docs/CHANGELOG.md) and make a backup. Then update the image:

```sh
docker compose pull
docker compose stop server
docker compose up -d --wait
```

Database migrations run before the new server starts, and there is no way back other than
restoring the backup. For a new minor version, download `compose.yaml` again or change
`LIBERTY_IMAGE`. The [upgrade guide](../UPGRADING.md) covers rehearsals and rollback.

For full control over updates, set `LIBERTY_IMAGE` to a digest from the
[release notes](https://github.com/getliberty/liberty/releases).

## Check a deployment

`curl --fail http://127.0.0.1:7350/health` tells you that the server runs. It does not check
PostgreSQL or the bucket after startup, so monitor those separately.

Before you send real traffic, and after each upgrade or restore, check through the public
hostname that

- a signed-in reader can fetch a private document and an anonymous request cannot;
- an uploaded file and image download with the same bytes, and
  [private assets](../README.md#private-assets) stay private;
- a second browser receives an edit as soon as you publish it.
