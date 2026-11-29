#!/bin/sh
# Builds the Tivio image (All-in-One) with the pins of versions.env.
#
# Usage: aio/build.sh [BAKE_OPTION...]
#   AIO_TAGS=tivio:local            comma-separated tags (default shown)
#   AIO_PLATFORMS=linux/arm64       comma-separated platforms (default: the
#                                   builder's own)
#   BAKE_OPTION                     passed to docker buildx bake, e.g. --load,
#                                   --push or --progress=plain
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

# versions.env: KEY=value lines (see its header); every pin becomes a bake
# variable of the same name.
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        ""|"#"*) continue ;;
        *=*) ;;
        *) echo "versions.env: unexpected line: $line" >&2; exit 1 ;;
    esac
    key=${line%%=*}
    case "$key" in
        *[!A-Z0-9_]*|[!A-Z]*) echo "versions.env: invalid key: $key" >&2; exit 1 ;;
    esac
    export "$key=${line#*=}"
done < versions.env

# The source commit for backup manifests (empty outside a git checkout).
if [ -z "${TIVIO_GIT_COMMIT:-}" ]; then
    TIVIO_GIT_COMMIT=$(git rev-parse HEAD 2>/dev/null || printf 'unknown')
fi
export TIVIO_GIT_COMMIT

exec docker buildx bake -f aio/docker-bake.hcl "$@" aio
