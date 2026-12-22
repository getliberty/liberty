# Build the Docker image

The [release workflow](../../.github/workflows/release.yml) publishes images to
`ghcr.io/getliberty/liberty`. Build your own only to run unreleased code.

To package a checkout, use a native Debian 13 Linux builder matching the
deployment architecture, with rustup, build-essential, pkg-config, NASM,
Git, Docker Buildx, Node.js 26 and pnpm installed. Start at the repository root on a clean,
fixed revision. The workspace pins Rust and resolves SQL queries offline.
The Docker build receives the staged Linux executable and the license and
third-party notices from the same checkout, which the image keeps under
`/usr/share/doc/liberty/`, and the built Console.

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
  (cd apps/console && pnpm install --frozen-lockfile && pnpm build)
  stage=$(mktemp -d)
  trap 'rm -rf "$stage"' EXIT
  deploy/image/stage-notices.sh "$stage"
  install -Dm0555 target/dist/liberty "$stage/dist/$arch/liberty"
  cp -R apps/console/dist "$stage/console"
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
