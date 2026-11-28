# shellcheck shell=sh
# Shared by the All-in-One scripts: paths, the shared library of the launcher
# (scripts/lib, copied to $TIVIO_SHARE) and the resolved settings.

PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH

# The one data directory of the container.
TIVIO_CONFIG=/config
# Files from the repository: .env.example, scripts/lib, database/migrations,
# assets/avatars.
TIVIO_SHARE=/usr/local/share/tivio
# Settings resolved at start (secrets included), readable by root only.
TIVIO_RUN=/run/tivio
TIVIO_RUNTIME_ENV=$TIVIO_RUN/runtime.env

die() {
    echo "tivio-aio: error: $*" >&2
    exit 1
}

info() {
    echo "tivio-aio: $*"
}

. "$TIVIO_SHARE/scripts/lib/env.sh"
. "$TIVIO_SHARE/scripts/lib/secrets.sh"
. "$TIVIO_SHARE/scripts/lib/instance.sh"

# load_runtime_env: the resolved settings as shell variables (not exported;
# each service exports only what its Compose service gets).
load_runtime_env() {
    [ -r "$TIVIO_RUNTIME_ENV" ] || die "$TIVIO_RUNTIME_ENV is missing (the init service did not run)"
    # shellcheck disable=SC1090
    . "$TIVIO_RUNTIME_ENV"
}

# tivio_psql: psql as in ./tivio, here on the local socket of the database.
tivio_psql() {
    PGPASSWORD=$POSTGRES_PASSWORD psql -h /var/run/postgresql -p 5432 "$@"
}
