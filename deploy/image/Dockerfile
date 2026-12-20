# See deploy/compose/README.md for the native Linux build and staging commands.
# The build context contains the staged executable and notices.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl libgcc-s1 \
    && rm -rf /var/lib/apt/lists/*

ARG TARGETARCH
COPY --chmod=0555 dist/${TARGETARCH}/liberty /liberty
COPY notices/ /usr/share/doc/liberty/
USER 65532:65532
# Catch incompatible architectures or missing runtime libraries before publishing.
RUN ["/liberty", "--version"]
ENV LIBERTY_LISTEN=0.0.0.0:7350
EXPOSE 7350
ENTRYPOINT ["/liberty"]
CMD ["serve"]
