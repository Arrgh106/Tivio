#!/bin/sh

set -eu
# Run from the repository root: image pins from versions.env, settings from .env.
: "${COMPOSE_ENV_FILES:=versions.env,.env}"
export COMPOSE_ENV_FILES
# Compose or All-in-One: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

HELPER_IMAGE="alpine:3.22.1"

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

query() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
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

tivio_exec storage sh \
    -c "printf 'restore fixture' > /var/lib/storage/$sentinel"

backup_output=$(tivio_cli backup)
backup_dir=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
[ -d "$(tivio_host_path "$backup_dir")" ] || { echo "Backup directory was not created" >&2; exit 1; }
case "$(basename "$backup_dir")" in
    tivio-*) ;;
    *) echo "Backup directory is not named tivio-*: $backup_dir" >&2; exit 1 ;;
esac

query "delete from auth.users where id = '$user_id'" >/dev/null
tivio_exec storage rm \
    -f "/var/lib/storage/$sentinel"

[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "0" ] || {
    echo "Fixture user was not deleted before restore" >&2
    exit 1
}

tivio_cli restore "$backup_dir" --yes

[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || {
    echo "Fixture user was not restored" >&2
    exit 1
}

[ "$(query "select count(*) from public.addons where user_id = '$user_id'")" = "2" ] || {
    echo "Fixture addons were not restored" >&2
    exit 1
}

sentinel_value=$(tivio_exec storage cat \
    "/var/lib/storage/$sentinel")
[ "$sentinel_value" = "restore fixture" ] || {
    echo "Storage sentinel was not restored" >&2
    exit 1
}

query "delete from auth.users where id = '$user_id'" >/dev/null
tivio_exec storage rm \
    -f "/var/lib/storage/$sentinel"

echo "OK  database and Storage backup/restore"
