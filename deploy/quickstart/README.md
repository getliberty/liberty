# Run the local API with Docker

From the repository root, start Docker with Compose v2 or newer and run

```sh
docker compose up -d --wait
```

The first run downloads the build dependencies and compiles Liberty inside Docker. It starts PostgreSQL 18, applies migrations and imports [three posts and two authors](../dev/seed/demo.ndjson) into the public `production` dataset of project `demo`. The API listens on `127.0.0.1:7350`. PostgreSQL has no published host port.

## Query the posts

Open [the posts query](http://demo.localhost:7350/v2025-02-19/data/query/production?query=*%5B_type%20%3D%3D%20%22post%22%5D%7Btitle%7D) in a browser or run

```sh
curl -fsSG 'http://demo.localhost:7350/v2025-02-19/data/query/production' \
  --data-urlencode 'query=*[_type == "post"] | order(publishedAt desc){title, "author": author->name}'
```

The first result should be **The quiet hike home** by Mira Vos. If your resolver cannot find `demo.localhost`, add `--resolve demo.localhost:7350:127.0.0.1` to curl. Keep the hostname in the URL so Liberty can identify the project.

## Use the CLI

The API requires authorization for writes. Run CLI commands through the same entrypoint so they use the generated database credentials.

```sh
docker compose run --rm server --version
```

For local Studio access, allow only its exact origin. Adjust the port to match the editor.

```sh
LIBERTY_CORS_ORIGINS=demo=http://localhost:3333 docker compose up -d --wait
```

This enables cross-origin requests for that origin. You still need a user account and a project role to edit. For a guided tour of the Console, see the [local Console demo](../dev/demo.md).

## Keep or reset the data

Run `docker compose down` to stop the stack. The database, its generated application password and uploaded files live in three project-scoped volumes. Keep them together. Restarting with `docker compose up -d --wait` skips the sample import when the dataset already contains documents. To rebuild after source changes, add `--build`.

**Resetting deletes the local database and all uploads.** To start over, run `docker compose down -v` from the repository root.

## Use a release image

When a release is available, check out its matching source tag and set `LIBERTY_IMAGE` to the exact image reference including `@sha256:` and the digest from the release. Then run `docker compose up --no-build -d --wait`. Keep that variable set for subsequent Compose commands. The checkout supplies the startup scripts and sample data.

The quickstart serves HTTP on loopback with local file storage. For an HTTPS endpoint, HTTP/2 streaming and an external S3-compatible bucket, follow the [deployment guide](../compose/README.md).
