# BuildKit selects only the stages needed for the chosen input.
# Releases (default): docker buildx build --load -f deploy/image/Dockerfile stage
# Checkout: docker buildx build --load --build-arg ARTIFACTS=source -f deploy/image/Dockerfile .
ARG ARTIFACTS=release

FROM scratch AS release
ARG TARGETARCH
COPY dist/${TARGETARCH}/liberty /dist/${TARGETARCH}/liberty
COPY notices/ /notices/
COPY console/ /console/

FROM --platform=$BUILDPLATFORM node:26-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS console
WORKDIR /src/apps/console
RUN npm install --global pnpm@12.23.0
COPY apps/console/package.json apps/console/pnpm-lock.yaml apps/console/pnpm-workspace.yaml ./
COPY apps/console/codegen/package.json codegen/
RUN pnpm install --frozen-lockfile
COPY apps/console/ ./
RUN pnpm build

FROM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential nasm pkg-config ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock LICENSE ./
COPY .sqlx/ .sqlx/
COPY apps/console/brand/icons/favicon-32.png apps/console/brand/icons/
COPY apps/console/emails/generated/ apps/console/emails/generated/
COPY benches/ benches/
COPY fuzz/ fuzz/
COPY xtask/ xtask/
COPY crates/ crates/
COPY docs/third-party-notices.md docs/
COPY deploy/image/stage-notices.sh deploy/image/
ARG TARGETARCH
ARG PROFILE=dist
ARG JOBS=4
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=liberty-target-${TARGETARCH},sharing=locked \
    set -eu; \
    case "$PROFILE" in dist) out=dist;; dev) out=debug;; *) exit 2;; esac; \
    SQLX_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --profile "$PROFILE" \
      --jobs "$JOBS" -p liberty-server --bin liberty; \
    install -Dm0555 "target/$out/liberty" "/stage/dist/$TARGETARCH/liberty"; \
    sh deploy/image/stage-notices.sh /stage

FROM scratch AS source
COPY --from=builder /stage/ /
COPY --from=console /src/apps/console/dist/ /console/

# Both inputs expose the same artifact tree. Export it with --target stage.
FROM ${ARTIFACTS} AS stage

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl libgcc-s1 \
    && rm -rf /var/lib/apt/lists/*

ARG TARGETARCH
COPY --from=stage --chmod=0555 /dist/${TARGETARCH}/liberty /liberty
COPY --from=stage /notices/ /usr/share/doc/liberty/
COPY --from=stage /console/ /usr/share/liberty/console/
USER 65532:65532
# Catch incompatible architectures or missing runtime libraries before publishing.
RUN ["/liberty", "--version"]
ENV LIBERTY_LISTEN=0.0.0.0:7350 \
    LIBERTY_CONSOLE_HTTP=0.0.0.0:7351 \
    LIBERTY_CONSOLE_APP=/usr/share/liberty/console
EXPOSE 7350 7351
ENTRYPOINT ["/liberty"]
CMD ["serve"]
