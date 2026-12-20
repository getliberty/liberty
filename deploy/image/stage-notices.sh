#!/bin/sh
# Stage only release notices from the same checkout as the binary.
set -eu
umask 022
dest="${1:?usage: deploy/image/stage-notices.sh STAGE}/notices"
for source in LICENSE docs/third-party-notices.md crates/*/THIRD-PARTY-NOTICES; do
  mkdir -p "$dest/$(dirname "$source")"
  install -m 0644 "$source" "$dest/$source"
done
