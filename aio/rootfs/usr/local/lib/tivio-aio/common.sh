# shellcheck shell=sh
# Shared by the All-in-One scripts: paths, the shared library of the launcher
# (scripts/lib, copied to $TIVIO_SHARE) and the resolved settings.

TIVIO_PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
PATH=$TIVIO_PATH
export PATH

# The one data directory of the container.
TIVIO_CONFIG=/config
# Files from the repository: .env.example, scripts/lib, database/migrations,
# assets/avatars.
TIVIO_SHARE=/usr/local/share/tivio
# Settings resolved at start (secrets included), readable by root only.
TIVIO_RUN=/run/tivio
TIVIO_RUNTIME_ENV=$TIVIO_RUN/runtime.env
# Nothing sourced later (runtime.env, image-env) may change these: an
# assignment to them stops the script instead.
readonly TIVIO_PATH TIVIO_CONFIG TIVIO_SHARE TIVIO_RUN TIVIO_RUNTIME_ENV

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
    # init only writes allowlisted keys; the program search path of the
    # root scripts stays fixed regardless (a literal, not a variable).
    PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    export PATH
}

# tivio_psql: psql as in ./tivio, here on the local socket of the database.
tivio_psql() {
    PGPASSWORD=$POSTGRES_PASSWORD psql -h /var/run/postgresql -p 5432 "$@"
}

# storage_xattrs dump|check|apply|repair: the extended attributes (object
# metadata) of the Storage files under /config/storage
# (scripts/lib/storage-xattrs.js), as tivio-storage with the Node and
# fs-xattr of the Storage service and no other environment (no settings or
# secrets); stdin, stdout and fd 3 passed through.
storage_xattrs() {
    s6-setuidgid tivio-storage env -i LD_LIBRARY_PATH=/opt/storage/lib NODE_PATH=/opt/storage/app/node_modules \
        /opt/storage/bin/node "$TIVIO_SHARE/scripts/lib/storage-xattrs.js" "$1" "$TIVIO_CONFIG/storage"
}
