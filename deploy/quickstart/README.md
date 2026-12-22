# Run Liberty on your computer

With Docker and Compose v2 installed, run

```sh
curl -fsSL https://raw.githubusercontent.com/getliberty/liberty/main/compose.yaml | docker compose -f - up -d --wait
```

This starts PostgreSQL 18 and Liberty, and puts three posts and two authors in the public
`production` dataset of project `demo`. The API listens on `127.0.0.1:7350`. PostgreSQL has
no published port.

## Query the posts

Open [the posts query](http://demo.localhost:7350/v2025-02-19/data/query/production?query=*%5B_type%20%3D%3D%20%22post%22%5D%7Btitle%7D) in a browser or run

```sh
curl -fsSG 'http://demo.localhost:7350/v2025-02-19/data/query/production' \
  --data-urlencode 'query=*[_type == "post"] | order(publishedAt desc){title, "author": author->name}'
```

The first result is **The quiet hike home** by Mira Vos. If `demo.localhost` cannot be found,
add `--resolve demo.localhost:7350:127.0.0.1` to curl. Keep the hostname in the URL, because
Liberty reads the project from it.

## Connect Studio

Create an account and make it an administrator of the project. The first command asks for a
password.

```sh
docker compose -p liberty-demo exec server /liberty user create --id me --name "Me" --email me@example.com
docker compose -p liberty-demo exec server /liberty member add --project demo --user me --role administrator
```

Point a Studio that runs on `http://localhost:3333` at the demo and sign in with
**Email and password**:

```ts
projectId: "demo",
dataset: "production",
apiHost: "http://localhost:7350",
```

For another port, start the demo with `LIBERTY_CORS_ORIGINS=demo=http://localhost:<port>` set.
The demo serves plain HTTP, which is fine for a quick look. For daily work Studio
[needs HTTP/2](../README.md#http2-for-studio), so [run Liberty on a server](../compose/README.md).

For a tour of the Console, see the [local Console demo](../dev/demo.md).

## Stop, reset or update

```sh
docker compose -p liberty-demo down      # stop and keep the data
docker compose -p liberty-demo down -v   # stop and delete the data
docker pull ghcr.io/getliberty/liberty   # fetch the newest release for the next start
```

Start it again with the first command on this page. It leaves existing documents alone.

## Run your checkout

To run the code in a clone instead of the released image, build it from the repository root:

```sh
docker compose -f compose.yaml -f deploy/quickstart/build.yaml up -d --build --wait
```
