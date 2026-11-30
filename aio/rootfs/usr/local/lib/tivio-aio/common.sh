# shellcheck shell=sh
# Shared by the All-in-One scripts: paths, the shell library (aio/lib,
# copied to $TIVIO_SHARE/lib) and the resolved settings.

TIVIO_PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
PATH=$TIVIO_PATH
export PATH

# The one data directory of the container.
TIVIO_CONFIG=/config
# Files from the repository: aio/defaults.env, aio/lib, database/migrations,
# assets/avatars.
TIVIO_SHARE=/usr/local/share/tivio
# Settings resolved at start (secrets included), readable by root only.
TIVIO_RUN=/run/tivio
TIVIO_RUNTIME_ENV=$TIVIO_RUN/runtime.env
# The newest Storage and GoTrue migrations of this image (aio/Dockerfile).
TIVIO_IMAGE_LEVELS=/usr/local/lib/tivio-aio/image-levels.env
# Nothing sourced later (runtime.env, image-env) may change these: an
# assignment to them stops the script instead.
readonly TIVIO_PATH TIVIO_CONFIG TIVIO_SHARE TIVIO_RUN TIVIO_RUNTIME_ENV TIVIO_IMAGE_LEVELS

die() {
    echo "tivio-aio: error: $*" >&2
    exit 1
}

info() {
    echo "tivio-aio: $*"
}

. "$TIVIO_SHARE/lib/env.sh"
. "$TIVIO_SHARE/lib/secrets.sh"
. "$TIVIO_SHARE/lib/instance.sh"

# load_runtime_env: the resolved settings as shell variables (not exported;
# each service exports only its own, see service).
load_runtime_env() {
    [ -r "$TIVIO_RUNTIME_ENV" ] || die "$TIVIO_RUNTIME_ENV is missing (the init service did not run)"
    # shellcheck disable=SC1090
    . "$TIVIO_RUNTIME_ENV"
    # init only writes allowlisted keys; the program search path of the
    # root scripts stays fixed regardless (a literal, not a variable).
    PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    export PATH
}

# tivio_psql: psql on the local socket of the database.
tivio_psql() {
    PGPASSWORD=$POSTGRES_PASSWORD psql -h /var/run/postgresql -p 5432 "$@"
}

# storage_xattrs dump|check|apply|repair: the extended attributes (object
# metadata) of the Storage files under /config/storage
# (aio/lib/storage-xattrs.js), as tivio-storage with the Node binary of the
# Storage image, Tivio's own fs-xattr (never Storage's node_modules) and no
# other environment (no settings or secrets); stdin, stdout and fd 3 passed
# through.
storage_xattrs() {
    s6-setuidgid tivio-storage env -i LD_LIBRARY_PATH=/opt/storage/lib NODE_PATH=/usr/local/lib/tivio-aio/node_modules \
        /opt/storage/bin/node "$TIVIO_SHARE/lib/storage-xattrs.js" "$1" "$TIVIO_CONFIG/storage"
}

# The single files in /config (secrets.env, overrides.env, import.env, ...)
# belong to PUID, and so does /config: PUID can replace any of them at any
# moment, also with a symbolic or hard link to a file of root, Postgres or
# the image. Root therefore opens each of them once and works only on what
# it opened, never on the path again; writes go through PUID.

# tivio_service_uids: the uids of the service users of the image (postgres
# and the tivio-* users), comma separated; fails when they cannot be read.
tivio_service_uids() {
    service_uids_list=$(getent passwd | awk -F: '$1 == "postgres" || $1 ~ /^tivio-/ { printf "%s%s", sep, $3; sep = "," }') || return 1
    case "$service_uids_list" in
        "" | *[!0-9,]*) return 1 ;;
    esac
    echo "$service_uids_list"
}

# tivio_user_file_snapshot FILE COPY UID GID [SERVICE_UIDS]: FILE opened once
# (fd 7, read only); refused unless the opened file is FILE itself (not
# reached through a link), a regular file without other hard links, and
# UID's or another user's that is neither root nor a service user
# (SERVICE_UIDS, comma separated; default tivio_service_uids): PUID can
# move such a file there (from backups/, say; a rename needs no right on the
# file), and chowning it would hand it to PUID. That opened file becomes
# UID:GID's with mode 0600 (through the descriptor, so a swap after the
# check changes nothing else), and its content is copied to COPY (empty: no
# copy). A missing FILE is fine: nothing happens, no COPY. The open runs
# in its own sh under a time limit: a FILE swapped for a FIFO in between
# would block it (an open for reading and writing would not, but it would
# create the target of a dangling link), so that fails the start instead of
# hanging it.
tivio_user_file_snapshot() {
    [ ! -L "$1" ] || die "$1 is a symbolic link; put the file itself into $TIVIO_CONFIG"
    [ -e "$1" ] || return 0
    [ -f "$1" ] || die "$1 is not a regular file"
    snapshot_services=${5:-$(tivio_service_uids)} || die "cannot read the service users of the image"
    snapshot_status=0
    timeout 30 sh -c "$TIVIO_USER_FILE_OPEN" sh "$1" "$2" "$3" "$4" "$TIVIO_CONFIG" "$snapshot_services" || snapshot_status=$?
    case "$snapshot_status" in
        0) ;;
        1) exit 1 ;;
        124|137|143) die "$1 could not be opened in time (is it a FIFO?); put the file itself into $TIVIO_CONFIG" ;;
        *) die "$1 could not be opened or read (status $snapshot_status)" ;;
    esac
}
TIVIO_USER_FILE_OPEN='set -u
fail() { echo "tivio-aio: error: $*" >&2; exit 1; }
{ command exec 7< "$1"; } 2>/dev/null || fail "cannot open $1"
[ "$(readlink /proc/self/fd/7)" = "$1" ] || fail "$1 is a symbolic link; put the file itself into $5"
[ -f /proc/self/fd/7 ] || fail "$1 is not a regular file"
[ "$(stat -L -c %h /proc/self/fd/7)" = 1 ] || fail "$1 has other hard links; put a file of its own into $5"
case "${6-}" in
    "" | *[!0-9,]*) fail "the service users could not be read; not starting without them" ;;
esac
owner=$(stat -L -c %u /proc/self/fd/7) || fail "cannot read the owner of $1"
if [ "$owner" != "$3" ]; then
    fix="If it really is your file, run on the host: chown $3:$4 <host folder of $5>${1#"$5"}. Otherwise remove it. Then start again"
    [ "$owner" != 0 ] || fail "$1 belongs to root, not to PUID (uid $3); it is not handed to PUID. $fix"
    case ",$6," in
        *",$owner,"*) fail "$1 belongs to a service user of the image (uid $owner), not to PUID (uid $3); it is not handed to PUID. $fix" ;;
    esac
fi
chown "$3:$4" /proc/self/fd/7 || fail "cannot change the owner of $1"
chmod 0600 /proc/self/fd/7 || fail "cannot change the mode of $1"
if [ -n "$2" ]; then
    cat <&7 > "$2" || fail "cannot read $1"
fi'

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
