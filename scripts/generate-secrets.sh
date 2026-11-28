#!/bin/sh

set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

die() {
    echo "Error: $*" >&2
    exit 1
}

[ -f .env ] || die ".env does not exist"
command -v openssl >/dev/null 2>&1 || die "openssl is required"

# Shared with ./tivio and the All-in-One image: only missing secrets (empty or
# generate-me, as in a fresh copy of .env.example) are generated.
. "$ROOT/scripts/lib/env.sh"
. "$ROOT/scripts/lib/secrets.sh"

tivio_fill_secrets .env

chmod 600 .env
echo "Generated deployment secrets in .env"
