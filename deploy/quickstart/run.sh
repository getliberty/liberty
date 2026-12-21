#!/bin/sh
set -eu

password=$(cat /run/liberty/password)
export LIBERTY_DATABASE_URL="postgres://liberty:${password}@postgres/liberty"
if [ "$1" = serve ]; then
    /liberty migrate
    # Without --replace, seed leaves a populated dataset untouched.
    /liberty seed --project demo --dataset production --acl-mode public \
        --documents /quickstart/demo.ndjson
fi
exec /liberty "$@"
