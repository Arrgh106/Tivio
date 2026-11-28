#!/bin/sh
# Smoke test: move a Compose installation to the All-in-One container and
# back, the way docs and spec describe it (backup -> new container with the
# Compose .env as /config/import.env -> tivio restore).
#
#  1. On the running Compose stack: a fixture account (signed in, with a
#     refresh token) and a Storage file, then ./tivio backup.
#  2. A new AIO container takes over the .env secrets; restores that must
#     stop do so before any change (other key fingerprint, other migration
#     count, no fingerprint, no --yes).
#  3. tivio restore: the account signs in on the AIO with its password, the
#     Compose access token and refresh token still work (devices stay signed
#     in), its add-ons and the Storage file are there.
#  4. docker stop leaves Postgres cleanly shut down.
#  5. Back: tivio backup in the AIO, ./tivio restore of it into Compose.
#
# Run from the repository root with a running Compose stack whose public
# sign-up is on (the CI full-stack job), after ./tivio up:
#   AIO_IMAGE=tivio-aio:local ./tests/smoke-aio-migrate.sh
# AIO_PORT (default 18480) is the host port of the AIO container.
set -eu
: "${COMPOSE_ENV_FILES:=versions.env,.env}"
export COMPOSE_ENV_FILES

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_PORT=${AIO_PORT:-18480}
AIO_NAME=tivio-aio-migrate-smoke
AIO_URL="http://127.0.0.1:$AIO_PORT"

fail() {
    echo "FAIL $*" >&2
    exit 1
}
pass() {
    echo "PASS $*"
}

env_value() {
    grep "^$1=" .env | tail -n 1 | cut -d= -f2-
}

compose_query() {
    docker compose exec -T db psql -U supabase_admin -d "$(env_value POSTGRES_DB)" -Atc "$1"
}

command -v jq >/dev/null 2>&1 || fail "jq is required"

public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
stamp=$(date -u +%s)
email="aio-migrate-$stamp@example.invalid"
password="Migrate-$(openssl rand -hex 12)"
sentinel="aio-migrate-$stamp.txt"

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-migrate.XXXXXX")
# /config gets owners of the container users (Postgres data); remove it from
# inside a container.
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        echo "--- AIO log (last lines)" >&2
        docker logs --tail 60 "$AIO_NAME" 2>&1 | grep -v '^{"level":"info"' >&2 || true
    fi
    docker rm -f "$AIO_NAME" >/dev/null 2>&1 || true
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/config >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/config/backups"

# auth_json URL BODY: POST to GoTrue with the publishable key.
auth_post() {
    curl -sS -X POST \
        -H "apikey: $anon_key" \
        -H "Content-Type: application/json" \
        --data "$2" \
        "$1"
}

# --- 1. Compose: fixture and backup -------------------------------------------

status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
    -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/signup")
case "$status" in
    200|201) ;;
    *) fail "signup on Compose: HTTP $status (is DISABLE_SIGNUP=false?)" ;;
esac
session=$(auth_post "$public_url/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
access_token=$(printf '%s' "$session" | jq -er .access_token) || fail "password sign-in on Compose"
refresh_token=$(printf '%s' "$session" | jq -er .refresh_token) || fail "refresh token on Compose"
user_id=$(compose_query "select id from auth.users where email = '$email'")
[ -n "$user_id" ] || fail "fixture user was not created"

docker compose run --rm --no-deps --entrypoint sh storage \
    -c "printf 'migrate fixture' > /var/lib/storage/$sentinel"

backup_output=$(./tivio backup)
compose_backup=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
[ -d "$compose_backup" ] || fail "Compose backup was not written"
grep -q '^KEY_FINGERPRINT=v1:' "$compose_backup/manifest.env" || fail "Compose backup has no key fingerprint"
grep -qx 'CREATED_BY=compose' "$compose_backup/manifest.env" || fail "Compose backup is not marked CREATED_BY=compose"
backup_name=$(basename "$compose_backup")
pass "Compose backup with key fingerprint ($backup_name)"

# --- 2. AIO: first start with the Compose secrets -----------------------------

cp .env "$CFG/config/import.env"
cp -R "$compose_backup" "$CFG/config/backups/"
docker run -d --name "$AIO_NAME" \
    -p "127.0.0.1:$AIO_PORT:80" \
    -v "$CFG/config:/config" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL="$AIO_URL" \
    -e TIVIO_PROXY_HOPS=1 \
    "$AIO_IMAGE" >/dev/null

wait_healthy() {
    tries=0
    while :; do
        state=$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$AIO_NAME")
        case "$state" in
            "running healthy") return 0 ;;
            exited*) fail "AIO container exited ($state)" ;;
        esac
        tries=$((tries + 1))
        [ "$tries" -lt 200 ] || fail "AIO container not healthy after 10 minutes ($state)"
        sleep 3
    done
}
wait_healthy
pass "AIO started with the imported secrets"

aio() {
    docker exec "$AIO_NAME" tivio "$@"
}

aio_users() {
    curl -fsS -H "apikey: $(env_value SERVICE_ROLE_KEY)" -H "Authorization: Bearer $(env_value SERVICE_ROLE_KEY)" \
        "$AIO_URL/auth/v1/admin/users?per_page=1000" | jq '.users | length'
}

backup_dirs() {
    ls "$CFG/config/backups" | sort | tr '\n' ' '
}

[ "$(aio_users)" = "0" ] || fail "the new AIO installation already has users"

# variant NAME SED: a copy of the Compose backup with an edited manifest and
# new checksums.
variant() {
    rm -rf "$CFG/config/backups/$1"
    cp -R "$CFG/config/backups/$backup_name" "$CFG/config/backups/$1"
    sed -i "$2" "$CFG/config/backups/$1/manifest.env"
    (cd "$CFG/config/backups/$1" && sha256sum database.dump storage.tar.gz manifest.env > SHA256SUMS)
}
variant other-keys "s/^KEY_FINGERPRINT=.*/KEY_FINGERPRINT=v1:$(openssl rand -hex 16):$(openssl rand -hex 32)/"
variant other-version 's/^MIGRATION_COUNT=.*/MIGRATION_COUNT=999/'
variant no-fingerprint '/^KEY_FINGERPRINT/d'

# refused NAME PATTERN ARG...: tivio restore fails with PATTERN, and nothing
# changed: no user, no safety backup, every service still up.
refused() {
    refused_name=$1
    refused_pattern=$2
    shift 2
    before=$(backup_dirs)
    if output=$(aio restore "$@" 2>&1); then
        fail "$refused_name: restore succeeded"
    fi
    printf '%s' "$output" | grep -Fq -- "$refused_pattern" || fail "$refused_name: unexpected output: $output"
    [ "$(backup_dirs)" = "$before" ] || fail "$refused_name: a backup was written"
    [ "$(aio_users)" = "0" ] || fail "$refused_name: the data changed"
    docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "$refused_name: services were stopped"
    pass "$refused_name stops before any change"
}
refused "restore without --yes" "restore is destructive" "$backup_name"
refused "restore with other secrets" "backup was made with other secrets" other-keys --yes
refused "restore of another version" "backup has 999 migrations" other-version --yes
refused "restore without fingerprint" "--allow-missing-fingerprint" no-fingerprint --yes
rm -rf "$CFG/config/backups/other-keys" "$CFG/config/backups/other-version" "$CFG/config/backups/no-fingerprint"

# --- 3. AIO: restore of the Compose backup ------------------------------------

aio restore "$backup_name" --yes
pass "tivio restore of the Compose backup"

session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "password sign-in on the AIO: $session"
pass "fixture account signs in on the AIO with its password"

user=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/auth/v1/user") ||
    fail "the Compose access token is not accepted by the AIO"
[ "$(printf '%s' "$user" | jq -r .id)" = "$user_id" ] || fail "the Compose access token names another user"
pass "Compose access token still valid (same JWT_SECRET)"

refreshed=$(auth_post "$AIO_URL/auth/v1/token?grant_type=refresh_token" "{\"refresh_token\":\"$refresh_token\"}")
printf '%s' "$refreshed" | jq -e '.access_token | length > 20' >/dev/null || fail "the Compose refresh token does not work on the AIO: $refreshed"
pass "Compose session continues on the AIO (refresh token)"

addons=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/rest/v1/addons?select=id" | jq length)
[ "$addons" = "2" ] || fail "fixture add-ons on the AIO: $addons"
pass "fixture data restored (2 add-ons)"

[ "$(docker exec "$AIO_NAME" cat "/config/storage/$sentinel")" = "migrate fixture" ] || fail "Storage file was not restored"
pass "Storage file restored"

safety=$(ls "$CFG/config/backups" | grep -vx "$backup_name" | head -n 1)
[ -n "$safety" ] && grep -qx 'CREATED_BY=aio' "$CFG/config/backups/$safety/manifest.env" || fail "no AIO safety backup"
pass "safety backup written by the AIO ($safety)"

aio doctor > /dev/null || fail "tivio doctor after the restore"
pass "tivio doctor after the restore"

# --- 4. Clean shutdown --------------------------------------------------------

docker stop -t 60 "$AIO_NAME" >/dev/null
cluster_state=$(docker run --rm --user 100:101 --entrypoint /nix/var/nix/profiles/default/bin/pg_controldata \
    -v "$CFG/config:/config" "$AIO_IMAGE" /config/postgres/data | sed -n 's/^Database cluster state: *//p')
[ "$cluster_state" = "shut down" ] || fail "Postgres after docker stop: $cluster_state"
pass "Postgres cleanly shut down after the restore"

# --- 5. Back: AIO backup -> Compose restore -----------------------------------

docker start "$AIO_NAME" >/dev/null
wait_healthy
aio_output=$(aio backup)
aio_backup=$(printf '%s\n' "$aio_output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
[ -n "$aio_backup" ] && [ -f "$CFG/config/backups/$aio_backup/manifest.env" ] || fail "AIO backup was not written"
grep -qx 'CREATED_BY=aio' "$CFG/config/backups/$aio_backup/manifest.env" || fail "AIO backup is not marked CREATED_BY=aio"
pass "tivio backup in the AIO ($aio_backup)"

compose_query "delete from auth.users where id = '$user_id'" >/dev/null
docker compose run --rm --no-deps --entrypoint rm storage -f "/var/lib/storage/$sentinel"
./tivio restore "$CFG/config/backups/$aio_backup" --yes >/dev/null
[ "$(compose_query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || fail "AIO backup: user not restored into Compose"
[ "$(docker compose run --rm --no-deps --entrypoint cat storage "/var/lib/storage/$sentinel")" = "migrate fixture" ] ||
    fail "AIO backup: Storage file not restored into Compose"
pass "AIO backup restored into Compose"

compose_query "delete from auth.users where id = '$user_id'" >/dev/null
docker compose run --rm --no-deps --entrypoint rm storage -f "/var/lib/storage/$sentinel"
echo "OK  Compose -> All-in-One -> Compose backup and restore"
