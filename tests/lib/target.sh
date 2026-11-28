# shellcheck shell=sh
# The installation the smoke tests run against. The same tests, with the same
# asserts, run against the Compose stack (the default: nothing to set) and
# against the All-in-One container (tests/smoke-aio.sh sets these):
#
#   TIVIO_ENV_FILE  settings and keys, KEY=value lines (default .env). For
#                   the All-in-One container: the settings it resolved from
#                   /config (tests/lib/aio-env writes them).
#   TIVIO_EXEC      exec wrapper, called as: TIVIO_EXEC SERVICE PROGRAM ARG...
#                   (default tests/lib/compose-exec; tests/lib/aio-exec).
#                   SERVICE is db (psql, pg_restore) or storage (files under
#                   /var/lib/storage).
#   TIVIO_CLI       the operator tool (default ./tivio; tests/lib/aio-tivio).
#   TIVIO_HOST_CONFIG  host directory mounted as /config (All-in-One only):
#                   paths the tool prints under /config are read there.
#
# Source it from the repository root (the tests run from there).

TIVIO_TESTS_LIB=$(CDPATH= cd -- "$(dirname "$0")/lib" && pwd)
: "${TIVIO_ENV_FILE:=.env}"
: "${TIVIO_EXEC:=$TIVIO_TESTS_LIB/compose-exec}"
: "${TIVIO_CLI:=./tivio}"
export TIVIO_ENV_FILE TIVIO_EXEC TIVIO_CLI

# tivio_exec SERVICE PROGRAM ARG...
tivio_exec() {
    "$TIVIO_EXEC" "$@"
}

# tivio_cli COMMAND ARG...
tivio_cli() {
    "$TIVIO_CLI" "$@"
}

# tivio_host_path PATH: PATH as printed by the tool, seen from the host.
tivio_host_path() {
    if [ -n "${TIVIO_HOST_CONFIG:-}" ]; then
        case "$1" in
            /config/*)
                printf '%s\n' "$TIVIO_HOST_CONFIG/${1#/config/}"
                return
                ;;
        esac
    fi
    printf '%s\n' "$1"
}
