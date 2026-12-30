#!/bin/sh
# The smoke suite against the All-in-One container: the tests and asserts of
# the former Compose full-stack job, unchanged (spec, Klärung 9; the tests
# reach the container through tests/lib/target.sh).
#
#  - A new container with an empty /config and public sign-up on, like the
#    former full-stack job (DISABLE_SIGNUP=false, the same catalog URL).
#  - The migration upgrade case, which starts from the bootstrap state: the
#    first start sees every migration but the latest (a copy of
#    database/migrations mounted over the image's), then the latest file is
#    added, as a new image would bring it, and smoke-upgrade runs "migrate".
#  - Then the full-stack job's order: assert-schema, signup, discovery,
#    workflows, security (gateway rules on the internal listener), account
#    import, Tivio, backup/restore; plus the tivio schema checks
#    (assert-tivio-schema, also run in the tivio job against a test
#    database) against the container's database.
#
# The container uses the host network: the tests reach the edge proxy at
# http://127.0.0.1 and the internal gateway at 127.0.0.1:8000
# (GATEWAY_TEST_URL), and tivio import-account inside the container reaches
# the same public URL as the tests. Ports 80, 3000, 3001, 5000, 5001, 5432,
# 8000, 8080, 9000 and 9999 must be free (a CI runner).
#
#   AIO_IMAGE=tivio:local ./tests/smoke-aio.sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_NAME=${AIO_NAME:-tivio-aio-smoke}

fail() {
    echo "FAIL $*" >&2
    exit 1
}

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-smoke.XXXXXX")
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        echo "--- AIO log (last lines)" >&2
        docker logs --tail 80 "$AIO_NAME" 2>&1 | grep -v '^{"level":"info"' >&2 || true
    fi
    docker rm -f "$AIO_NAME" >/dev/null 2>&1 || true
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/config >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/config" "$CFG/migrations"

latest_migration=""
for migration in database/migrations/*.sql; do
    latest_migration=$migration
done
[ -n "$latest_migration" ] || fail "no migrations in database/migrations"
for migration in database/migrations/*.sql; do
    [ "$migration" = "$latest_migration" ] || cp "$migration" "$CFG/migrations/"
done
chmod 0755 "$CFG/migrations"
chmod 0644 "$CFG/migrations"/*.sql

docker run -d --name "$AIO_NAME" \
    --network host \
    -v "$CFG/config:/config" \
    -v "$CFG/migrations:/usr/local/share/tivio/database/migrations:ro" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL=http://127.0.0.1 \
    -e TIVIO_PROXY_HOPS=1 \
    -e DISABLE_SIGNUP=false \
    "$AIO_IMAGE" >/dev/null

tries=0
while :; do
    state=$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$AIO_NAME")
    case "$state" in
        "running healthy") break ;;
        exited*) fail "AIO container exited ($state)" ;;
    esac
    tries=$((tries + 1))
    [ "$tries" -lt 200 ] || fail "AIO container not healthy after 10 minutes ($state)"
    sleep 3
done
echo "OK  All-in-One container healthy (first start, empty /config)"

# The country database of the geo restriction: root's, and readable by the
# tivio service user (who has to get through its directory).
geo_dir=/usr/share/tivio
geo_db=$geo_dir/dbip-country-lite.mmdb
geo_modes=$(docker exec "$AIO_NAME" stat -c '%U:%G %a' "$geo_dir" "$geo_db" | paste -sd'|' -)
[ "$geo_modes" = "root:root 755|root:root 644" ] || fail "owner and mode of $geo_dir and $geo_db: $geo_modes"
docker exec "$AIO_NAME" s6-setuidgid tivio-tivio head -c 16 "$geo_db" >/dev/null ||
    fail "tivio-tivio cannot read $geo_db"
echo "OK  country database readable by tivio-tivio"

"$ROOT/tests/lib/aio-env" "$AIO_NAME" > "$CFG/aio.env"
TIVIO_ENV_FILE="$CFG/aio.env"
TIVIO_EXEC="$ROOT/tests/lib/aio-exec"
TIVIO_CLI="$ROOT/tests/lib/aio-tivio"
TIVIO_AIO_CONTAINER=$AIO_NAME
TIVIO_HOST_CONFIG="$CFG/config"
export TIVIO_ENV_FILE TIVIO_EXEC TIVIO_CLI TIVIO_AIO_CONTAINER TIVIO_HOST_CONFIG
grep -qx 'SUPABASE_PUBLIC_URL=http://127.0.0.1' "$TIVIO_ENV_FILE" || fail "unexpected public URL in the resolved settings"
grep -qx 'DISABLE_SIGNUP=false' "$TIVIO_ENV_FILE" || fail "sign-up is not enabled for the smoke tests"

# The new image's migration.
cp "$latest_migration" "$CFG/migrations/"
chmod 0644 "$CFG/migrations"/*.sql

run() {
    echo "--- $*"
    "$@" || fail "$*"
}
run ./tests/smoke-upgrade.sh
run ./tests/assert-schema.sh
run bash ./tests/assert-tivio-schema.sh
run ./tests/smoke-signup.sh
run ./tests/smoke-discovery.sh
run ./tests/smoke-workflows.sh
run env GATEWAY_TEST_URL=http://127.0.0.1:8000 ./tests/smoke-security.sh
run ./tests/smoke-account-import.sh
run ./tests/smoke-tivio.sh
run ./tests/smoke-backup-restore.sh
docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "AIO not healthy after the suite"
echo "OK  smoke suite against the All-in-One container"
