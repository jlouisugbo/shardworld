#!/usr/bin/env bash
set -euo pipefail

URL="${SW_POSTGRES_URL:-postgres://sw:sw@localhost:5432/shardworld}"

if [[ "$URL" =~ postgres://([^:@/]+)(:([^@/]*))?@([^:/]+)(:([0-9]+))?/([^/?]+) ]]; then
    PGUSER="${BASH_REMATCH[1]}"
    PGPASSWORD="${BASH_REMATCH[3]:-}"
    PGHOST="${BASH_REMATCH[4]}"
    PGPORT="${BASH_REMATCH[6]:-5432}"
    PGDATABASE="${BASH_REMATCH[7]}"
else
    echo "SW_POSTGRES_URL is not a postgres:// URL: ${URL}" >&2
    exit 1
fi

export PGUSER PGHOST PGPORT PGDATABASE
if [[ -n "$PGPASSWORD" ]]; then
    export PGPASSWORD
fi

if command -v pg_isready >/dev/null 2>&1; then
    echo "==> postgres: pg_isready -h ${PGHOST} -p ${PGPORT} -U ${PGUSER} -d ${PGDATABASE}"
    pg_isready -h "$PGHOST" -p "$PGPORT" -U "$PGUSER" -d "$PGDATABASE"
    echo "    postgres OK"
    exit 0
fi

if command -v docker >/dev/null 2>&1; then
    echo "==> postgres: docker pg_isready -h ${PGHOST} -p ${PGPORT} -U ${PGUSER} -d ${PGDATABASE}"
    docker run --rm \
        -e PGPASSWORD="${PGPASSWORD:-}" \
        --add-host="host.docker.internal:host-gateway" \
        postgres:16 \
        pg_isready -h host.docker.internal -p "$PGPORT" -U "$PGUSER" -d "$PGDATABASE"
    echo "    postgres OK"
    exit 0
fi

echo "Install postgresql-client (pg_isready) or docker to verify postgres" >&2
exit 1
