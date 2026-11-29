#!/bin/sh
# Smoke test: move a Compose installation to the All-in-One container and
# back, the way docs and spec describe it (backup -> new container with the
# Compose .env as /config/import.env -> tivio restore).
#
#  1. On the running Compose stack: a fixture account (signed in, with a
#     refresh token), a Storage file and an object uploaded through the
#     Storage API, then ./tivio backup.
#  2. A new AIO container takes over the .env secrets; restores that must
#     stop do so before any change (other key fingerprint, other migration
#     count, no fingerprint, no --yes).
#  3. tivio restore: the account signs in on the AIO with its password, the
#     Compose access token and refresh token still work (devices stay signed
#     in), its add-ons and the Storage file are there, and the object's GET
#     through the public Storage API answers 200 with its Content-Type.
#  4. docker stop leaves Postgres cleanly shut down.
#  5. Back: tivio backup in the AIO, ./tivio restore of it into Compose (the
#     object's GET again).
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
. "$ROOT/tests/lib/storage-object.sh"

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

# A Tivio web session. Its cookie is sealed with TIVIO_SECRET_KEY (AES-GCM,
# the same seal as the stored source credentials), so the AIO accepting it
# shows that what Tivio encrypted on Compose decrypts there.
case "$(env_value TIVIO_PROXY_MODE)" in
    bundled|external) compose_tivio=$public_url ;;
    *) compose_tivio="http://localhost:$(env_value TIVIO_PORT)" ;;
esac
tivio_headers=$(mktemp)
status=$(curl -sS -o /dev/null -D "$tivio_headers" -w '%{http_code}' -X POST \
    --data-urlencode "email=$email" --data-urlencode "password=$password" \
    "$compose_tivio/manage/anmelden")
tivio_cookie=$(tr -d '\r' < "$tivio_headers" | sed -n 's/^[Ss]et-[Cc]ookie: \(tivio_session=[^;]*\).*/\1/p' | tail -n 1)
rm -f "$tivio_headers"
[ "$status" = 303 ] && [ -n "$tivio_cookie" ] || fail "Tivio sign-in on Compose: HTTP $status, no session cookie"

# tivio_signed_in URL COOKIE: the login page sends signed-in sessions on to
# the overview (303), everyone else gets the form (200).
tivio_signed_in() {
    [ "$(curl -sS -o /dev/null -w '%{http_code}' -H "Cookie: $2" "$1/manage/anmelden")" = 303 ]
}
tivio_signed_in "$compose_tivio" "$tivio_cookie" || fail "the Tivio session does not work on Compose"

docker compose run --rm --no-deps --entrypoint sh storage \
    -c "printf 'migrate fixture' > /var/lib/storage/$sentinel"

# An object through the Storage API (not a catalog avatar: those are
# uploaded again after a restore). Its GET needs the extended attributes of
# its file (Content-Type, Cache-Control), which busybox tar drops.
service_key=$(env_value SERVICE_ROLE_KEY)
object_path="avatars/aio-migrate-$stamp.png"
object_file=$(ls assets/avatars/*.png | head -n 1)
object_cache="public, max-age=4243"
storage_upload "$public_url" "$service_key" "$object_path" "$object_file" image/png "$object_cache" ||
    fail "object upload on Compose"
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "Compose before the backup" ||
    fail "object GET on Compose"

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
    (cd "$CFG/config/backups/$1" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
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
refused "restore without fingerprint" "backup has no key fingerprint" no-fingerprint --yes
# A Storage archive with a link in it (to a secret of /config).
variant link-archive 's/^$//'
mkdir -p "$CFG/link-tree/d"
echo "file" > "$CFG/link-tree/d/f"
ln -s /config/secrets.env "$CFG/link-tree/secrets"
tar -czf "$CFG/config/backups/link-archive/storage.tar.gz" -C "$CFG/link-tree" .
(cd "$CFG/config/backups/link-archive" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
refused "restore of a Storage archive with a link" "holds something other than plain files and directories" link-archive --yes
rm "$CFG/link-tree/secrets"
ln "$CFG/link-tree/d/f" "$CFG/link-tree/d/hard"
tar -czf "$CFG/config/backups/link-archive/storage.tar.gz" -C "$CFG/link-tree" .
(cd "$CFG/config/backups/link-archive" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
refused "restore of a Storage archive with a hard link" "holds something other than plain files and directories" link-archive --yes
rm -rf "$CFG/config/backups/link-archive" "$CFG/link-tree"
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

tivio_signed_in "$AIO_URL" "tivio_session=not-a-session" && fail "the AIO accepts any Tivio session cookie"
tivio_signed_in "$AIO_URL" "$tivio_cookie" || fail "the Compose Tivio session (sealed with TIVIO_SECRET_KEY) is not accepted by the AIO"
pass "Compose Tivio session decrypts on the AIO (same TIVIO_SECRET_KEY)"

addons=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/rest/v1/addons?select=id" | jq length)
[ "$addons" = "2" ] || fail "fixture add-ons on the AIO: $addons"
pass "fixture data restored (2 add-ons)"

[ "$(docker exec "$AIO_NAME" cat "/config/storage/$sentinel")" = "migrate fixture" ] || fail "Storage file was not restored"
pass "Storage file restored"

storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "AIO after the restore" ||
    fail "object GET on the AIO after the restore"
pass "restored object served by the AIO Storage API (200, image/png, its Cache-Control)"

safety=$(ls "$CFG/config/backups" | grep -vx "$backup_name" | head -n 1)
[ -n "$safety" ] && grep -qx 'CREATED_BY=aio' "$CFG/config/backups/$safety/manifest.env" || fail "no AIO safety backup"
pass "safety backup written by the AIO ($safety)"

aio doctor > /dev/null || fail "tivio doctor after the restore"
pass "tivio doctor after the restore"

# A restore that fails while replacing the data (a dump cut in half that
# still matches its checksums): the database stays as it was, the services
# stay stopped, and the recovery command the tool prints works from there.
aio_sql() {
    docker exec -e PGPASSWORD="$(env_value POSTGRES_PASSWORD)" "$AIO_NAME" \
        psql -h /var/run/postgresql -U supabase_admin -d "$(env_value POSTGRES_DB)" -Atc "$1"
}
variant broken-dump 's/^$//'
dump="$CFG/config/backups/broken-dump/database.dump"
dump_size=$(wc -c < "$dump")
head -c $((dump_size / 2)) "$dump" > "$dump.half"
mv "$dump.half" "$dump"
(cd "$CFG/config/backups/broken-dump" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
if failed_output=$(aio restore broken-dump --yes 2>&1); then
    fail "restore of a damaged dump succeeded"
fi
printf '%s' "$failed_output" | grep -q "could not restore the database (it was left unchanged)" ||
    fail "damaged dump: unexpected output: $failed_output"
recovery=$(printf '%s\n' "$failed_output" | sed -n 's/.*Restore the safety backup with: //p' | tail -n 1)
[ -n "$recovery" ] || fail "damaged dump: no recovery command in: $failed_output"
[ "$(printf '%s\n' "$failed_output" | grep -c 'Error:')" = 1 ] ||
    fail "damaged dump: the failure is reported more than once: $failed_output"
[ "$(aio_sql "select count(*) from auth.users where id = '$user_id'")" = "1" ] ||
    fail "damaged dump: the database was changed"
pass "failed restore leaves the database unchanged (one transaction)"
if docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null 2>&1; then
    fail "damaged dump: the services were started again"
fi
pass "failed restore leaves the services stopped and prints: $recovery"
case "$recovery" in
    "tivio restore "*" --yes") ;;
    *) fail "unexpected recovery command: $recovery" ;;
esac
# shellcheck disable=SC2086
docker exec "$AIO_NAME" $recovery > /dev/null || fail "the printed recovery command failed"
docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "services not back after the recovery"
session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "sign-in after the recovery: $session"
pass "printed recovery command restores the safety backup from the stopped state"
rm -rf "$CFG/config/backups/broken-dump"

# --- 4. Clean shutdown --------------------------------------------------------

# Files without their attributes (as after a restore with an older version):
# the next start repairs them (seed-avatars oneshot) before anything else.
object_name=${object_path#avatars/}
docker exec -u tivio-storage "$AIO_NAME" sh -c "find /config/storage -type f -path '*/avatars/$object_name/*' |
    while read -r f; do cp \"\$f\" \"\$f.tmp\" && mv \"\$f.tmp\" \"\$f\"; done"
case "$(storage_public_get "$AIO_URL" "$object_path" /dev/null)" in
    "500 "*) ;;
    *) fail "the object still answers without its file attributes" ;;
esac

docker stop -t 60 "$AIO_NAME" >/dev/null
cluster_state=$(docker run --rm --user 100:101 --entrypoint /nix/var/nix/profiles/default/bin/pg_controldata \
    -v "$CFG/config:/config" "$AIO_IMAGE" /config/postgres/data | sed -n 's/^Database cluster state: *//p')
[ "$cluster_state" = "shut down" ] || fail "Postgres after docker stop: $cluster_state"
pass "Postgres cleanly shut down after the restore"

# --- 5. Back: AIO backup -> Compose restore -----------------------------------

docker start "$AIO_NAME" >/dev/null
wait_healthy
storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "AIO after a start with files without attributes" ||
    fail "the start did not repair the Storage file metadata"
docker logs "$AIO_NAME" 2>&1 | grep -q 'OK  Storage metadata checked for' || fail "no Storage metadata repair in the start log"
pass "container start repairs Storage files without attributes"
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
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "Compose after the AIO backup" ||
    fail "object GET on Compose after restoring the AIO backup"
pass "AIO backup restored into Compose (object served with its Content-Type)"

compose_query "delete from auth.users where id = '$user_id'" >/dev/null
storage_delete "$public_url" "$service_key" "$object_path"
docker compose run --rm --no-deps --entrypoint rm storage -f "/var/lib/storage/$sentinel"
echo "OK  Compose -> All-in-One -> Compose backup and restore"
