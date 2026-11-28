#!/bin/sh
# ./tivio import-account: import an account from the official Nuvio cloud
# into this Compose installation (scripts/lib/import-account.sh, shared with
# the All-in-One image).

set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
# Image pins from versions.env, settings from .env (as in ./tivio).
COMPOSE_ENV_FILES=versions.env,.env
export COMPOSE_ENV_FILES

die() {
    echo "Error: $*" >&2
    exit 1
}

. "$ROOT/scripts/lib/env.sh"
. "$ROOT/scripts/lib/import-account.sh"

tivio_setting() {
    envfile_get .env "$1"
}

tivio_psql() {
    docker compose exec -T db psql "$@"
}

tivio_import_prepare() {
    [ -f .env ] || die "not configured; run ./tivio setup first"
    command -v docker >/dev/null 2>&1 || die "Docker is required"
    docker compose version >/dev/null 2>&1 || die "Docker Compose v2 is required"
    kong_port=$(tivio_setting KONG_HTTP_PORT)
    case "$kong_port" in
        ""|*[!0-9]*) die "KONG_HTTP_PORT must be a port number" ;;
    esac
    TIVIO_LOCAL_API_URL="http://127.0.0.1:$kong_port"
}

TIVIO_IMPORT_COMMAND="./tivio import-account"
tivio_import_account "$@"
