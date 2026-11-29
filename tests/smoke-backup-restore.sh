#!/bin/sh

set -eu
# Run from the repository root: image pins from versions.env, settings from .env.
: "${COMPOSE_ENV_FILES:=versions.env,.env}"
export COMPOSE_ENV_FILES
# Compose or All-in-One: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"
. "$(dirname "$0")/lib/storage-object.sh"

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

HELPER_IMAGE="alpine:3.22.1"

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

query() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
}

stamp=$(date -u +%s)
email="restore-smoke-$stamp@example.invalid"
password="Restore-$(openssl rand -hex 12)"
sentinel="restore-smoke-$stamp.txt"
public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
service_key=$(env_value SERVICE_ROLE_KEY)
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

# An object uploaded through the Storage API, not one of the catalog avatars
# (those are uploaded again after a restore when their GET fails).
object_name="restore-smoke-$stamp.png"
object_path="avatars/$object_name"
object_file=$(ls assets/avatars/*.png | head -n 1)
object_cache="public, max-age=4242"
storage_upload "$public_url" "$service_key" "$object_path" "$object_file" image/png "$object_cache"
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "before the backup"
# The database copy of the metadata now differs from the file's extended
# attributes: a restore that brings back the attributes serves image/png, a
# restore of a backup without them repairs them from the database.
query "update storage.objects set metadata = metadata || '{\"mimetype\": \"image/x-tivio-db\", \"cacheControl\": \"max-age=99\"}'::jsonb where bucket_id = 'avatars' and name = '$object_name'" >/dev/null
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "after the database change"

backup_output=$(tivio_cli backup)
backup_dir=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
backup_host=$(tivio_host_path "$backup_dir")
[ -d "$backup_host" ] || { echo "Backup directory was not created" >&2; exit 1; }
case "$(basename "$backup_dir")" in
    tivio-*) ;;
    *) echo "Backup directory is not named tivio-*: $backup_dir" >&2; exit 1 ;;
esac
grep -qx 'FORMAT_VERSION=2' "$backup_host/manifest.env" || { echo "Backup is not format 2" >&2; exit 1; }
grep -Fq "\"path\":\"" "$backup_host/storage-xattrs.jsonl" &&
    grep -Fq "/avatars/$object_name/" "$backup_host/storage-xattrs.jsonl" || {
    echo "Backup has no extended attributes for $object_path" >&2
    exit 1
}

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

storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "after the restore"
echo "OK  restored object served with its own Content-Type and Cache-Control"

# A backup of format 1 (before storage-xattrs.jsonl, like every backup made
# before this version): the restore repairs the attributes from the
# database copy of the metadata.
legacy_name="$(basename "$backup_dir")-format1"
legacy_host="$(dirname "$backup_host")/$legacy_name"
cp -R "$backup_host" "$legacy_host"
rm -f "$legacy_host/storage-xattrs.jsonl"
sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=1/' "$legacy_host/manifest.env"
(cd "$legacy_host" && sha256sum database.dump storage.tar.gz manifest.env > SHA256SUMS)
tivio_cli restore "$(dirname "$backup_dir")/$legacy_name" --yes
storage_expect_object "$public_url" "$object_path" "$object_file" image/x-tivio-db "max-age=99" "after the restore of a format-1 backup"
echo "OK  format-1 backup: object metadata repaired from the database"

query "delete from auth.users where id = '$user_id'" >/dev/null
storage_delete "$public_url" "$service_key" "$object_path"
tivio_exec storage rm \
    -f "/var/lib/storage/$sentinel"

echo "OK  database and Storage backup/restore"
