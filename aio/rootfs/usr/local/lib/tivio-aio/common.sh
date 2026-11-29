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

# The single files in /config (secrets.env, overrides.env, import.env, ...)
# belong to PUID, and so does /config: PUID can replace any of them at any
# moment, also with a symbolic or hard link to a file of root, Postgres or
# the image. Root therefore opens each of them once and works only on what
# it opened, never on the path again; writes go through PUID.

# tivio_user_file_snapshot FILE COPY UID GID: FILE opened once (fd 7, read
# only); refused unless the opened file is FILE itself (not reached through
# a link) and a regular file without other hard links. That opened file
# becomes UID:GID's with mode 0600 (through the descriptor, so a swap after
# the check changes nothing else), and its content is copied to COPY (empty:
# no copy). A missing FILE is fine: nothing happens, no COPY. A FILE swapped
# for a FIFO in between blocks the open (PUID only stops its own start).
tivio_user_file_snapshot() {
    [ ! -L "$1" ] || die "$1 is a symbolic link; put the file itself into $TIVIO_CONFIG"
    [ -e "$1" ] || return 0
    [ -f "$1" ] || die "$1 is not a regular file"
    command exec 7< "$1" || die "cannot open $1"
    [ "$(readlink /proc/self/fd/7)" = "$1" ] || die "$1 is a symbolic link; put the file itself into $TIVIO_CONFIG"
    [ -f /proc/self/fd/7 ] || die "$1 is not a regular file"
    [ "$(stat -L -c %h /proc/self/fd/7)" = 1 ] || die "$1 has other hard links; put a file of its own into $TIVIO_CONFIG"
    chown "$3:$4" /proc/self/fd/7
    chmod 0600 /proc/self/fd/7
    if [ -n "$2" ]; then
        cat <&7 > "$2" || die "cannot read $1"
    fi
    exec 7<&-
}

# tivio_user_file_write FILE UID GID: stdin into FILE, written by UID:GID: a
# new file next to it (mode 0600), renamed over FILE. A link at FILE is
# replaced, not followed, and root never writes into /config itself.
tivio_user_file_write() {
    s6-applyuidgid -u "$2" -g "$3" -G "$3" sh -c '
        umask 077
        temp=$(mktemp "$1.tmp.XXXXXX") || exit 1
        if cat > "$temp" && mv -fT "$temp" "$1"; then
            exit 0
        fi
        rm -f "$temp"
        exit 1
    ' sh "$1"
}

# tivio_user_file_move FILE TARGET UID GID: rename FILE to TARGET as UID:GID.
tivio_user_file_move() {
    s6-applyuidgid -u "$3" -g "$4" -G "$4" mv -fT "$1" "$2"
}
