#!/bin/sh

set -eu
# Run from the repository root against an All-in-One container: tests/lib/target.sh.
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

# The migration levels of Storage and GoTrue as the backup records them.
storage_level() {
    query "select max(id) from storage.migrations"
}
auth_level() {
    query "select max(version::numeric) from auth.schema_migrations where version ~ '^[0-9]+\$'"
}

# refused_restore NAME PATTERN BACKUP: tivio restore BACKUP fails with
# PATTERN before any change: no safety backup, the fixture user stays.
refused_restore() {
    backups_before=$(ls "$(dirname "$backup_host")" | wc -l)
    if refused_output=$(tivio_cli restore "$3" --yes 2>&1); then
        echo "$1: the restore succeeded" >&2
        exit 1
    fi
    printf '%s' "$refused_output" | grep -Fq -- "$2" || {
        echo "$1: unexpected output: $refused_output" >&2
        exit 1
    }
    [ "$(ls "$(dirname "$backup_host")" | wc -l)" = "$backups_before" ] || { echo "$1: a safety backup was written" >&2; exit 1; }
    [ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || { echo "$1: data changed" >&2; exit 1; }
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
# Two add-ons of the fixture (a new account gets none since migration 37).
query "insert into public.addons (user_id, profile_id, url, name, enabled, sort_order) values ('$user_id', 1, 'https://addon-a.example.invalid/manifest.json', 'Fixture A', true, 0), ('$user_id', 1, 'https://addon-b.example.invalid/manifest.json', 'Fixture B', true, 1)" >/dev/null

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
current_storage_level=$(storage_level)
current_auth_level=$(auth_level)
grep -qx "STORAGE_MIGRATION_LEVEL=$current_storage_level" "$backup_host/manifest.env" &&
    grep -qx "AUTH_MIGRATION_LEVEL=$current_auth_level" "$backup_host/manifest.env" || {
    echo "Backup does not record the Storage ($current_storage_level) and Auth ($current_auth_level) migration levels: $(cat "$backup_host/manifest.env")" >&2
    exit 1
}
# The levels the image ships (written at build time, root's, read-only)
# are the ones Storage and GoTrue migrated this database to.
image_levels_file=/usr/local/lib/tivio-aio/image-levels.env
[ "$(docker exec "$TIVIO_AIO_CONTAINER" stat -c '%U:%G %a' "$image_levels_file")" = "root:root 444" ] || {
    echo "$image_levels_file is not root's and read-only" >&2
    exit 1
}
image_levels=$(docker exec "$TIVIO_AIO_CONTAINER" cat "$image_levels_file")
[ "$image_levels" = "STORAGE_MIGRATION_LEVEL=$current_storage_level
AUTH_MIGRATION_LEVEL=$current_auth_level" ] || {
    echo "$image_levels_file does not match the database's levels (Storage $current_storage_level, Auth $current_auth_level): $image_levels" >&2
    exit 1
}
echo "OK  image-levels.env matches the database's Storage and Auth levels"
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

# An invalid storage-xattrs.jsonl whose checksum matches: the restore stops
# before any change (no safety backup, the data stays).
bad_name="$(basename "$backup_dir")-badxattrs"
bad_host="$(dirname "$backup_host")/$bad_name"
cp -R "$backup_host" "$bad_host"
printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"tivio/../../etc/passwd","xattrs":{"user.a":"eA=="}}\n' > "$bad_host/storage-xattrs.jsonl"
(cd "$bad_host" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
backups_before=$(ls "$(dirname "$backup_host")" | wc -l)
if bad_output=$(tivio_cli restore "$(dirname "$backup_dir")/$bad_name" --yes 2>&1); then
    echo "Restore of an invalid storage-xattrs.jsonl succeeded" >&2
    exit 1
fi
printf '%s' "$bad_output" | grep -q 'is invalid; nothing was changed' || {
    echo "Invalid storage-xattrs.jsonl: unexpected output: $bad_output" >&2
    exit 1
}
[ "$(ls "$(dirname "$backup_host")" | wc -l)" = "$backups_before" ] || { echo "Invalid storage-xattrs.jsonl: a safety backup was written" >&2; exit 1; }
[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || { echo "Invalid storage-xattrs.jsonl: data changed" >&2; exit 1; }
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "after the refused restore"
rm -rf "$bad_host"
echo "OK  invalid storage-xattrs.jsonl refused before any change"

# A backup made by a newer image (a newer Storage or GoTrue schema; its
# manifest says so, checksums matching): refused before any change, with a
# message naming both levels.
for newer_component in Storage Auth; do
    newer_name="$(basename "$backup_dir")-newer-$newer_component"
    newer_host="$(dirname "$backup_host")/$newer_name"
    cp -R "$backup_host" "$newer_host"
    case "$newer_component" in
        Storage) newer_level=$((current_storage_level + 1)) newer_key=STORAGE_MIGRATION_LEVEL current_level=$current_storage_level ;;
        Auth) newer_level=99991231235959 newer_key=AUTH_MIGRATION_LEVEL current_level=$current_auth_level ;;
    esac
    sed -i "s/^$newer_key=.*/$newer_key=$newer_level/" "$newer_host/manifest.env"
    (cd "$newer_host" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
    refused_restore "Backup with a newer $newer_component schema" \
        "its $newer_component schema is at migration $newer_level, this image migrates up to $current_level" \
        "$(dirname "$backup_dir")/$newer_name"
    rm -rf "$newer_host"
    echo "OK  backup with a newer $newer_component schema refused before any change"
done
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "after the refused newer backups"
# A Storage archive with anything but files and directories below its root
# (checksums matching): the restore stops before any change, in both
# variants. The archives come from this host's GNU tar.
crafted_tree=$(mktemp -d)
crafted_restore() {
    crafted_name="$(basename "$backup_dir")-$1"
    crafted_host="$(dirname "$backup_host")/$crafted_name"
    cp -R "$backup_host" "$crafted_host"
    cp "$crafted_tree/archive.tar.gz" "$crafted_host/storage.tar.gz"
    printf '{"format":"tivio-storage-xattrs","version":1}\n' > "$crafted_host/storage-xattrs.jsonl"
    (cd "$crafted_host" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
    backups_before=$(ls "$(dirname "$backup_host")" | wc -l)
    if crafted_output=$(tivio_cli restore "$(dirname "$backup_dir")/$crafted_name" --yes 2>&1); then
        echo "Restore of a Storage archive with $1 succeeded" >&2
        exit 1
    fi
    printf '%s' "$crafted_output" | grep -q 'holds something other than plain files and directories' || {
        echo "Storage archive with $1: unexpected output: $crafted_output" >&2
        exit 1
    }
    [ "$(ls "$(dirname "$backup_host")" | wc -l)" = "$backups_before" ] || { echo "Storage archive with $1: a safety backup was written" >&2; exit 1; }
    [ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || { echo "Storage archive with $1: data changed" >&2; exit 1; }
    rm -rf "$crafted_host"
    echo "OK  Storage archive with $1 refused before any change"
}
mkdir -p "$crafted_tree/files/d"
printf 'x' > "$crafted_tree/files/d/f"
ln -s /etc/passwd "$crafted_tree/files/d/link"
tar -czf "$crafted_tree/archive.tar.gz" -C "$crafted_tree/files" .
crafted_restore "a symbolic link"
rm "$crafted_tree/files/d/link"
ln "$crafted_tree/files/d/f" "$crafted_tree/files/d/hard"
tar -czf "$crafted_tree/archive.tar.gz" -C "$crafted_tree/files" .
crafted_restore "a hard link"
rm "$crafted_tree/files/d/hard"
mkfifo "$crafted_tree/files/d/fifo"
tar -czf "$crafted_tree/archive.tar.gz" -C "$crafted_tree/files" .
crafted_restore "a FIFO"
rm "$crafted_tree/files/d/fifo"
tar -czPf "$crafted_tree/archive.tar.gz" "$crafted_tree/files/d/f"
crafted_restore "an absolute path"
rm -rf "$crafted_tree"
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "after the refused restores"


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

# An installation restored by an older version: files without attributes
# (copied with busybox cp). The object and the catalog avatar that doctor
# checks answer with Storage's fallbacks (application/octet-stream,
# no-cache; Storage 1.60 and older: HTTP 500), doctor names storage-repair,
# and that fixes both.
avatar_name=$(basename "$object_file")
tivio_exec storage sh -c "find /var/lib/storage/ -type f \\( -path '*/avatars/$object_name/*' -o -path '*/avatars/$avatar_name/*' \\) |
    while read -r f; do cp \"\$f\" \"\$f.tmp\" && mv \"\$f.tmp\" \"\$f\"; done"
broken=$(storage_public_get "$public_url" "$object_path" /dev/null)
case "$broken" in
    "200 application/octet-stream|no-cache") ;;
    *) echo "Files without attributes: GET answered \"$broken\", expected \"200 application/octet-stream|no-cache\"" >&2; exit 1 ;;
esac
if doctor_output=$(tivio_cli doctor 2>&1); then
    echo "doctor passed with Storage files without attributes" >&2
    exit 1
fi
printf '%s' "$doctor_output" | grep -q 'storage-repair' || { echo "doctor names no repair: $doctor_output" >&2; exit 1; }
tivio_cli storage-repair
storage_expect_object "$public_url" "$object_path" "$object_file" image/x-tivio-db "max-age=99" "after storage-repair"
tivio_cli doctor >/dev/null || { echo "doctor fails after storage-repair" >&2; exit 1; }
echo "OK  doctor detects files without attributes, storage-repair fixes them"

# A start of the container repairs them too, before the avatar seeding
# (which would otherwise only replace the catalog avatars and let doctor
# pass); formerly ./tivio up of the Compose stack.
tivio_exec storage sh -c "find /var/lib/storage/ -type f -path '*/avatars/$object_name/*' |
    while read -r f; do cp \"\$f\" \"\$f.tmp\" && mv \"\$f.tmp\" \"\$f\"; done"
case "$(storage_public_get "$public_url" "$object_path" /dev/null)" in
    "200 application/octet-stream|no-cache") ;;
    *) echo "Files without attributes: the object still answers with its own metadata" >&2; exit 1 ;;
esac
tivio_restart || { echo "the container did not come back after the restart" >&2; exit 1; }
storage_expect_object "$public_url" "$object_path" "$object_file" image/x-tivio-db "max-age=99" "after a container start"
echo "OK  a container start repairs Storage files without attributes"

# A backup made by an older image (older Storage and GoTrue schemas): the
# restore accepts it, and Storage and GoTrue run their newer migrations
# again at the start. Simulated by forgetting the latest applied migration
# of each before the backup: the backup records the older levels and
# carries the shorter migration tables, the restore loads them, and the
# start after it must bring both back to the current level.
storage_rows=$(query "select count(*) from storage.migrations")
auth_rows=$(query "select count(*) from auth.schema_migrations")
query "delete from storage.migrations where id = (select max(id) from storage.migrations)" >/dev/null
query "delete from auth.schema_migrations where version ~ '^[0-9]+\$' and version::numeric = $current_auth_level" >/dev/null
older_storage_level=$(storage_level)
older_auth_level=$(auth_level)
older_output=$(tivio_cli backup)
older_dir=$(printf '%s\n' "$older_output" | sed -n 's/^Backup written to //p' | tail -n 1)
older_host=$(tivio_host_path "$older_dir")
grep -qx "STORAGE_MIGRATION_LEVEL=$older_storage_level" "$older_host/manifest.env" &&
    grep -qx "AUTH_MIGRATION_LEVEL=$older_auth_level" "$older_host/manifest.env" || {
    echo "Older backup: unexpected levels: $(cat "$older_host/manifest.env")" >&2
    exit 1
}
# The dump carries both migration tables (data-only dump of auth and
# storage), so the restore loads the backup's shorter ones.
older_toc=$(tivio_exec db pg_restore -l < "$older_host/database.dump")
printf '%s\n' "$older_toc" | grep -q ' TABLE DATA storage migrations ' &&
    printf '%s\n' "$older_toc" | grep -q ' TABLE DATA auth schema_migrations ' || {
    echo "Older backup: the dump does not carry storage.migrations and auth.schema_migrations" >&2
    exit 1
}
# The start after that backup already migrated this database again.
[ "$(storage_level)" = "$current_storage_level" ] && [ "$(auth_level)" = "$current_auth_level" ] || {
    echo "Storage or GoTrue did not migrate again at the start: Storage $(storage_level), Auth $(auth_level)" >&2
    exit 1
}
# Row versions before the restore: the oldest rows are loaded again by the
# restore (new xmin), the newest Storage row is written again by Storage
# after the restore (executed_at after its start), not kept or loaded.
oldest_storage_xmin() { query "select xmin::text from storage.migrations where id = (select min(id) from storage.migrations)"; }
oldest_auth_xmin() { query "select xmin::text from auth.schema_migrations where version = (select min(version) from auth.schema_migrations)"; }
# Review I-1: a restore of this older backup that fails after the database
# load (a root-owned file the Storage user cannot delete stops the Storage
# extraction) leaves the older migration rows and stopped services; the
# safety backup it names, at the image's levels, must still restore.
tivio_exec db sh -c 'mkdir /config/storage/restore-blocker && echo x > /config/storage/restore-blocker/f'
if failed_output=$(tivio_cli restore "$older_dir" --yes 2>&1); then
    echo "Restore with a blocked Storage extraction succeeded" >&2
    exit 1
fi
printf '%s' "$failed_output" | grep -q 'could not restore the Storage files' || {
    echo "Blocked restore: unexpected output: $failed_output" >&2
    exit 1
}
failed_safety=$(printf '%s\n' "$failed_output" | sed -n 's/^Safety backup written to //p' | tail -n 1)
[ -n "$failed_safety" ] || { echo "Blocked restore: no safety backup: $failed_output" >&2; exit 1; }
[ "$(storage_level)" = "$older_storage_level" ] && [ "$(auth_level)" = "$older_auth_level" ] || {
    echo "Blocked restore: the older migration rows were not loaded (Storage $(storage_level), Auth $(auth_level))" >&2
    exit 1
}
tivio_exec db rm -rf /config/storage/restore-blocker
tivio_cli restore "$(basename "$failed_safety")" --yes
[ "$(storage_level)" = "$current_storage_level" ] && [ "$(auth_level)" = "$current_auth_level" ] || {
    echo "After the safety backup: Storage $(storage_level), Auth $(auth_level)" >&2
    exit 1
}
[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || { echo "After the safety backup: fixture user missing" >&2; exit 1; }
echo "OK  the safety backup of a restore that failed after the load restores"
storage_xmin_before=$(oldest_storage_xmin)
auth_xmin_before=$(oldest_auth_xmin)
restore_started=$(query "select now()")
tivio_cli restore "$older_dir" --yes
[ "$(oldest_storage_xmin)" != "$storage_xmin_before" ] && [ "$(oldest_auth_xmin)" != "$auth_xmin_before" ] || {
    echo "Older backup: the migration tables were not replaced by the backup's rows" >&2
    exit 1
}
[ "$(query "select executed_at > '$restore_started'::timestamptz from storage.migrations where id = $current_storage_level")" = t ] || {
    echo "Older backup: the newest Storage migration was not run again after the restore" >&2
    exit 1
}
[ "$(storage_level)" = "$current_storage_level" ] && [ "$(query "select count(*) from storage.migrations")" = "$storage_rows" ] || {
    echo "Older backup: Storage did not migrate again after the restore: level $(storage_level), expected $current_storage_level" >&2
    exit 1
}
[ "$(auth_level)" = "$current_auth_level" ] && [ "$(query "select count(*) from auth.schema_migrations")" = "$auth_rows" ] || {
    echo "Older backup: GoTrue did not migrate again after the restore: level $(auth_level), expected $current_auth_level" >&2
    exit 1
}
[ "$(query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || { echo "Older backup: fixture user missing" >&2; exit 1; }
tivio_cli doctor >/dev/null || { echo "doctor fails after restoring an older backup" >&2; exit 1; }
echo "OK  backup with older Storage and Auth schemas restored, both migrated again at the start"

query "delete from auth.users where id = '$user_id'" >/dev/null
storage_delete "$public_url" "$service_key" "$object_path"
tivio_exec storage rm \
    -f "/var/lib/storage/$sentinel"

echo "OK  database and Storage backup/restore"
