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

You need a Linux server with Docker Compose v2, ports 80 and 443 open, and three DNS
records that point to it: `api.example.com`, `*.api.example.com` and
`console.example.com`. Liberty serves each project on its own subdomain, like Sanity does.

1. Download the files and generate a database password.

   ```sh
   mkdir liberty && cd liberty
   base=https://raw.githubusercontent.com/getliberty/liberty/main/deploy/compose
   curl -fsSLO "$base/compose.yaml" -O "$base/caddy.yaml"
   curl -fsSL "$base/.env.example" -o .env
   chmod 600 .env
   sed -i "s/^LIBERTY_PG_PASSWORD=.*/LIBERTY_PG_PASSWORD=$(openssl rand -hex 32)/" .env
   ```

2. In `.env`, replace `example.com` with your domain, and set the email address and
   password you want to sign in with. Then start Liberty.

   ```sh
   docker compose up -d --wait
   ```

3. [Create your first project](#create-your-first-project). Add
   `<project>.api.example.com` to `LIBERTY_HOSTS` in `.env`, after a comma, and run the
   last command again.

Caddy requests and renews the certificates. PostgreSQL has no public port, and its data
and your uploads are kept in Docker volumes.

## Your own proxy

Follow the steps above without `caddy.yaml`, and remove the `COMPOSE_FILE` and
`LIBERTY_HOSTS` lines from `.env`. Forward these hostnames to the same host:

| Hostname | Forward to |
| --- | --- |
| `api.example.com`, `*.api.example.com` | `127.0.0.1:7350`, or `LIBERTY_PORT` |
| `console.example.com` | `127.0.0.1:7351`, or `LIBERTY_CONSOLE_PORT` |

Keep the original `Host` header and serve HTTP/2 to browsers:
[Studio needs it](../README.md#http2-for-studio). The
[proxy guide](../README.md#behind-a-reverse-proxy) lists the headers to set.

## Coolify

Point `api.example.com`, `*.api.example.com` and `console.example.com` to your server.

1. Create a resource with **Docker Compose Empty** and paste
   [`coolify.yaml`](coolify.yaml). Coolify generates every password.
2. Under **Environment Variables**, set

   | Variable | Value |
   | --- | --- |
   | `LIBERTY_ADMIN_EMAIL` | The address you want to sign in with |
   | `LIBERTY_API_SUFFIXES` | `api.example.com` |
   | `LIBERTY_PUBLIC_CDN_URL` | `https://api.example.com` |
   | `LIBERTY_CONSOLE_HOST` | `console.example.com` |

3. Give the **server** service the domain `https://api.example.com:7350` and the
   **console** service `https://console.example.com:7351`. The port tells Coolify where to
   send traffic. Visitors use the normal HTTPS port.
4. Deploy. Your password is the value of `SERVICE_PASSWORD_CONSOLE`.
5. [Create your first project](#create-your-first-project). Add
   `https://<project>.api.example.com:7350` to the domains of the server, separated by a
   comma, and deploy again.

## Create your first project

Open `https://console.example.com`, sign in and create a project. You become its
administrator. Create a dataset under **Datasets**, and add the address of your deployed
Studio and website under **CORS origins**. `http://localhost:3333` is already allowed.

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
Webhooks with a signing secret or custom headers need a
[key file](../README.md#set-up-the-key-file) on the server and the Console.

Without the Console, the same steps work in a terminal:

```sh
docker compose exec server /liberty project create --organization default --name "Docs"
docker compose exec server /liberty member add --project <project> --user <user> --role administrator
```

`liberty org list --organization default` prints your user ID.

## Cloudflare in front

Cloudflare can serve your images and files from its cache, on the free plan too. Give
uploads their own hostname, and set the proxy status of each DNS record like this:

| Record | Proxy | Why |
| --- | --- | --- |
| `cdn.example.com` | On | Uploads never change under the same address, so they cache for a year |
| `api.example.com`, `*.api.example.com` | Off | Cloudflare's free certificate covers `*.example.com`, not a second level such as `<project>.api.example.com` |
| `console.example.com` | Off | Sign-in attempts are limited per visitor address, which a proxy hides |

Set `LIBERTY_PUBLIC_CDN_URL=https://cdn.example.com`. Liberty then serves only images and
files on that hostname. Add it to `LIBERTY_HOSTS`, or as another domain of the server in
Coolify. Set Cloudflare's SSL mode to **Full (strict)**.

The address of an upload is stored with it, so choose the hostname before you add content.
[Private assets](../README.md#private-assets) are never cached. To cache public queries as
well, see the [CDN guide](../README.md#edge-cdn-deployment-cloudflare--fastly).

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

Add `metrics.yaml` for a Prometheus that keeps the history of requests, latency and usage:

```sh
curl -fsSLO "https://raw.githubusercontent.com/getliberty/liberty/main/deploy/compose/metrics.yaml"
```

In `.env`, add it to `COMPOSE_FILE` and tell Liberty where to send its metrics. Without
Caddy, leave out `caddy.yaml`. Then run `docker compose up -d`.

```sh
COMPOSE_FILE=compose.yaml:caddy.yaml:metrics.yaml
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://prometheus:9090/api/v1/otlp/v1/metrics
```

Prometheus listens on `127.0.0.1:19090`. To show this history in the Console, give it an
HTTPS address for Prometheus: see the [metrics guide](metrics.md).

## Back up and restore

These commands copy the database and the uploads volume. Stopping Liberty keeps the two
consistent. If your uploads are in a bucket, use the [backup job](backup.md) instead.

```sh
docker compose stop
docker compose up -d --wait postgres
docker compose exec -T postgres pg_dump -U postgres -Fc liberty > liberty.dump
docker compose run --rm --no-deps -T --entrypoint tar server -C /var/lib/liberty -cf - . > assets.tar
docker compose up -d --wait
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
docker compose stop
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
