#!/bin/sh
# The database bootstrap of the All-in-One container, before any Tivio
# migration: the state its initdb scripts leave (Supabase roles, JWT, the
# Tivio baseline and auth trigger migrations), checked with
# tests/assert-schema.sh database (the asserts of the former Compose
# database-bootstrap job, unchanged), and the sign-up defaults of a new
# installation.
#
# The container starts with an empty /config and only its init and db
# services: the user bundle of s6 (/etc/s6-overlay/user-bundles.d/user) is
# replaced by one with just those two, so the migrate oneshot, which would
# apply every other migration, never runs. Postgres is the container's own:
# its init, its service script, its data directory under /config.
#
#   AIO_IMAGE=tivio:local ./tests/aio-database-bootstrap.sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_NAME=${AIO_NAME:-tivio-aio-bootstrap}

fail() {
    echo "FAIL $*" >&2
    exit 1
}

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-bootstrap.XXXXXX")
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        echo "--- AIO log (last lines)" >&2
        docker logs --tail 80 "$AIO_NAME" >&2 2>&1 || true
    fi
    docker rm -f "$AIO_NAME" >/dev/null 2>&1 || true
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/config >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/config" "$CFG/bundle"
: > "$CFG/bundle/init"
: > "$CFG/bundle/db"
chmod 0755 "$CFG/bundle"
chmod 0644 "$CFG/bundle/init" "$CFG/bundle/db"

docker run -d --name "$AIO_NAME" \
    -v "$CFG/config:/config" \
    -v "$CFG/bundle:/etc/s6-overlay/user-bundles.d/user/contents.d:ro" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL=http://127.0.0.1 \
    -e TIVIO_PROXY_HOPS=1 \
    "$AIO_IMAGE" >/dev/null

# Ready like the db check of the container (tivio-aio/check db): Postgres
# accepts TCP connections (the temporary server of the initialisation listens
# on the socket only) and the baseline migration is recorded.
tries=0
while :; do
    state=$(docker inspect -f '{{.State.Status}}' "$AIO_NAME")
    [ "$state" = running ] || fail "AIO container stopped ($state)"
    if docker exec "$AIO_NAME" pg_isready -q -h localhost -p 5432 -U postgres 2>/dev/null; then
        # The settings init resolved (the password of the queries).
        [ -s "$CFG/aio.env" ] || "$ROOT/tests/lib/aio-env" "$AIO_NAME" > "$CFG/aio.env" ||
            fail "cannot read the settings of the AIO container"
        baseline=$(TIVIO_ENV_FILE="$CFG/aio.env" TIVIO_AIO_CONTAINER="$AIO_NAME" "$ROOT/tests/lib/aio-exec" db \
            psql -h localhost -U supabase_admin -d postgres -Atc \
            "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000000')" 2>/dev/null || true)
        [ "$baseline" = t ] && break
    fi
    tries=$((tries + 1))
    [ "$tries" -lt 200 ] || fail "the database of the AIO container is not ready after 10 minutes"
    sleep 3
done
# Only init and db ran: no other service is up.
active=$(docker exec "$AIO_NAME" s6-rc -a list | grep -Ev '^(init|db|s6rc-.*|fix-attrs|legacy-.*|user|user2|base|preinit|stage0|logutil-.*)$' || true)
[ -z "$active" ] || fail "services other than init and db are up: $(printf '%s' "$active" | tr '\n' ' ')"
echo "OK  database of the All-in-One container initialised (only init and db)"

# The sign-up defaults of a new installation (no DISABLE_SIGNUP given), as
# init resolved them (the former full-stack job checked them in the .env of
# a new Compose installation).
grep -qx 'DISABLE_SIGNUP=true' "$CFG/aio.env" || fail "a new installation does not default to DISABLE_SIGNUP=true"
grep -qx 'ENABLE_ANONYMOUS_USERS=false' "$CFG/aio.env" || fail "a new installation does not default to ENABLE_ANONYMOUS_USERS=false"
echo "OK  sign-up defaults of a new installation (DISABLE_SIGNUP=true, ENABLE_ANONYMOUS_USERS=false)"

TIVIO_ENV_FILE="$CFG/aio.env"
TIVIO_EXEC="$ROOT/tests/lib/aio-exec"
TIVIO_AIO_CONTAINER=$AIO_NAME
export TIVIO_ENV_FILE TIVIO_EXEC TIVIO_AIO_CONTAINER
./tests/assert-schema.sh database || fail "bootstrap schema"
echo "OK  database bootstrap of the All-in-One container"
