#!/bin/sh
set -eu

# The upstream image runs this entrypoint as root and then drops to postgres.
# Only the database owner's password is shared with the non-root API.
password() {
    od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'
}
login=/run/liberty/password
if [ ! -s "$login" ]; then
    if [ -s "$PGDATA/PG_VERSION" ]; then
        echo 'Missing database-login volume for this existing quickstart database.' >&2
        exit 1
    fi
    (umask 077; password > "$login.tmp")
    chmod 0400 "$login.tmp"
    chown 65532:65532 "$login.tmp"
    mv "$login.tmp" "$login"
fi

# Docker creates empty named volumes as root. The API image runs as 65532.
chown 65532:65532 /quickstart/assets
chmod 0700 /quickstart/assets
POSTGRES_PASSWORD=$(password)
LIBERTY_PG_PASSWORD=$(cat "$login")
export POSTGRES_PASSWORD LIBERTY_PG_PASSWORD
exec docker-entrypoint.sh postgres
