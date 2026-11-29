# shellcheck shell=sh
# The installation the smoke tests run against: an All-in-One container
# (tests/smoke-aio.sh starts one and sets these). The asserts are the ones
# the tests had against the former Compose stack, unchanged.
#
#   TIVIO_AIO_CONTAINER  name of the running container (required).
#   TIVIO_ENV_FILE  settings and keys, KEY=value lines: the settings the
#                   container resolved from /config (tests/lib/aio-env writes
#                   them; required).
#   TIVIO_EXEC      exec wrapper, called as: TIVIO_EXEC SERVICE PROGRAM ARG...
#                   (default tests/lib/aio-exec). SERVICE is db (psql,
#                   pg_restore) or storage (files under /var/lib/storage).
#   TIVIO_CLI       the operator tool (default tests/lib/aio-tivio: tivio in
#                   the container).
#   TIVIO_HOST_CONFIG  host directory mounted as /config: paths the tool
#                   prints under /config are read there.
#
# Source it from the repository root (the tests run from there).

TIVIO_TESTS_LIB=$(CDPATH= cd -- "$(dirname "$0")/lib" && pwd)
: "${TIVIO_AIO_CONTAINER:?set TIVIO_AIO_CONTAINER to the All-in-One container to test (tests/smoke-aio.sh)}"
: "${TIVIO_ENV_FILE:?set TIVIO_ENV_FILE to the settings of the container (tests/lib/aio-env)}"
: "${TIVIO_EXEC:=$TIVIO_TESTS_LIB/aio-exec}"
: "${TIVIO_CLI:=$TIVIO_TESTS_LIB/aio-tivio}"
export TIVIO_AIO_CONTAINER TIVIO_ENV_FILE TIVIO_EXEC TIVIO_CLI

# tivio_exec SERVICE PROGRAM ARG...
tivio_exec() {
    "$TIVIO_EXEC" "$@"
}

# tivio_cli COMMAND ARG...
tivio_cli() {
    "$TIVIO_CLI" "$@"
}

# tivio_restart: restart the container and wait until every service is ready
# again (its healthcheck), like an update or a reboot of the host.
tivio_restart() {
    docker restart -t 60 "$TIVIO_AIO_CONTAINER" >/dev/null || return 1
    restart_tries=0
    until docker exec "$TIVIO_AIO_CONTAINER" /usr/local/lib/tivio-aio/healthcheck >/dev/null 2>&1; do
        restart_tries=$((restart_tries + 1))
        if [ "$restart_tries" -ge 200 ]; then
            echo "$TIVIO_AIO_CONTAINER not healthy 10 minutes after the restart" >&2
            return 1
        fi
        sleep 3
    done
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
