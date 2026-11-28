#!/bin/sh

set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

HELPER_IMAGE="alpine:3.22.1"

env_value() {
    grep "^$1=" .env | head -n 1 | cut -d= -f2-
}

query() {
    docker compose exec -T db psql -U supabase_admin -d postgres -Atc "$1"
}

email="restore-smoke-$(date -u +%s)@example.invalid"
password="Restore-$(openssl rand -hex 12)"
sentinel="restore-smoke-$(date -u +%s).txt"
public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
response=$(mktemp)

status=$(curl -sS -o "$response" -w '%{http_code}' \
    -X POST \
    -H "apikey: $anon_key" \
    -H "Authorization: Bearer $anon_key" \
    -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/signup")

rm -f "$response"
case "$status" in
    200|201) ;;
    *) echo "Signup failed with HTTP $status" >&2; exit 1 ;;
esac

user_id=$(query "select id from auth.users where email = '$email'")
[ -n "$user_id" ] || { echo "Fixture user was not created" >&2; exit 1; }

docker compose run --rm --no-deps --entrypoint sh storage \
    -c "printf 'restore fixture' > /var/lib/storage/$sentinel"

backup_output=$(./tivio backup)
backup_dir=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
[ -d "$backup_dir" ] || { echo "Backup directory was not created" >&2; exit 1; }
case "$(basename "$backup_dir")" in
    tivio-*) ;;
    *) echo "Backup directory is not named tivio-*: $backup_dir" >&2; exit 1 ;;
esac

query "delete from auth.users where id = '$user_id'" >/dev/null
docker compose run --rm --no-deps --entrypoint rm storage \
    -f "/var/lib/storage/$sentinel"

[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "0" ] || {
    echo "Fixture user was not deleted before restore" >&2
    exit 1
}

./tivio restore "$backup_dir" --yes

[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || {
    echo "Fixture user was not restored" >&2
    exit 1
}

[ "$(query "select count(*) from public.addons where user_id = '$user_id'")" = "2" ] || {
    echo "Fixture addons were not restored" >&2
    exit 1
}

sentinel_value=$(docker compose run --rm --no-deps --entrypoint cat storage \
    "/var/lib/storage/$sentinel")
[ "$sentinel_value" = "restore fixture" ] || {
    echo "Storage sentinel was not restored" >&2
    exit 1
}

query "delete from auth.users where id = '$user_id'" >/dev/null
docker compose run --rm --no-deps --entrypoint rm storage \
    -f "/var/lib/storage/$sentinel"

# A backup made before the rename is called nuvio-*; restore must accept it.
legacy_dir="$(dirname "$backup_dir")/nuvio-legacy-copy"
rm -rf "$legacy_dir"
cp -R "$backup_dir" "$legacy_dir"
./tivio restore "$legacy_dir" --yes
[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || {
    echo "Fixture user was not restored from a nuvio-* backup" >&2
    exit 1
}
rm -rf "$legacy_dir"
query "delete from auth.users where id = '$user_id'" >/dev/null
docker compose run --rm --no-deps --entrypoint rm storage \
    -f "/var/lib/storage/$sentinel"

echo "OK  database and Storage backup/restore (tivio-* and nuvio-* backups)"
