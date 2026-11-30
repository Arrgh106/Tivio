#!/bin/sh
# Unit tests for the backup format (aio/lib/backup.sh): the key
# fingerprint, every reason for a restore to stop, and that tivio restore (the
# tool of the container) stops before its first change, also for a Storage
# archive with anything but files and directories. No containers: the tool
# runs with a stub of common.sh and fake s6, pg_dump and pg_restore commands
# that record every call (tar and storage-xattrs.js run on this host). Needs
# openssl, sha256sum, tar, flock and node.
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-unit-backup.XXXXXX")
# The extraction tests leave directories of mode 0000 behind for a moment.
trap 'chmod -R u+rwX "$WORK" 2>/dev/null; rm -rf "$WORK"' EXIT

failures=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*" >&2; failures=$((failures + 1)); }

# --- The library with stub hooks ---------------------------------------------

die() {
    echo "Error: $*" >&2
    exit 1
}
. "$REPO/aio/lib/env.sh"
. "$REPO/aio/lib/secrets.sh"
. "$REPO/aio/lib/backup.sh"

SECRETS="$WORK/secrets.env"
tivio_secret_value() { envfile_get "$SECRETS" "$1"; }
tivio_backup_read() {
    [ -z "${READ_LOG:-}" ] || basename "$1" >> "$READ_LOG"
    sh -c "$TIVIO_BACKUP_READ_FILE" sh "$1" "${2:-}"
}
# The Storage hooks of backup.sh on this host: tar, storage-xattrs.js.
TIVIO_STORAGE_DIR="$WORK/storage-files"
tivio_storage_run() { "$@"; }
storage_xattrs() { node "$REPO/aio/lib/storage-xattrs.js" "$1"; }
tivio_check_storage_xattrs() {
    node "$REPO/aio/lib/storage-xattrs.js" check 3< "$1/storage.tar.gz" < "$1/$TIVIO_BACKUP_XATTRS"
}
MAKE_TAR="$REPO/tests/lib/make-tar.js"
tivio_psql() { die "tivio_psql is not used in these tests"; }
tivio_pg_tool() { die "tivio_pg_tool is not used in these tests"; }

new_secrets() {
    cp "$REPO/aio/defaults.env" "$SECRETS"
    tivio_fill_secrets "$SECRETS"
}

# expect_die NAME PATTERN COMMAND...: COMMAND exits non-zero and its error
# output contains PATTERN.
expect_die() {
    expect_name=$1
    expect_pattern=$2
    shift 2
    if ( "$@" ) > "$WORK/out" 2> "$WORK/err"; then
        fail "$expect_name: succeeded"
    elif grep -Fq -- "$expect_pattern" "$WORK/err"; then
        pass "$expect_name"
    else
        fail "$expect_name: unexpected message: $(cat "$WORK/err")"
    fi
}

# verify_backup DIR COUNT [STORAGE_LEVEL AUTH_LEVEL]: tivio_verify_backup
# with a new stage ($STAGE); the current Storage and Auth levels default to
# those of make_backup.
verify_backup() {
    STAGE=$(mktemp -d "$WORK/stage.XXXXXX")
    tivio_verify_backup "$1" "$2" "$STAGE" "${3-$UNIT_STORAGE_LEVEL}" "${4-$UNIT_AUTH_LEVEL}"
}
UNIT_STORAGE_LEVEL=81
UNIT_AUTH_LEVEL=20250731150234

expect_ok() {
    expect_name=$1
    shift
    if ( "$@" ) > "$WORK/out" 2> "$WORK/err"; then
        pass "$expect_name"
    else
        fail "$expect_name: $(cat "$WORK/err")"
    fi
}

# make_backup DIR COUNT: a backup of format 2 for the current secrets (fake
# dump; a small Storage archive and its attributes).
make_backup() {
    mkdir -p "$1"
    printf 'PGDMP fake dump\n' > "$1/database.dump"
    node "$MAKE_TAR" '[{"name":"./","type":"dir"},{"name":"./stub/","type":"dir"},{"name":"./stub/a.png","content":"png"}]' > "$1/storage.tar.gz"
    printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"stub/a.png","xattrs":{"user.supabase.content-type":"aW1hZ2UvcG5n"}}\n' > "$1/storage-xattrs.jsonl"
    tivio_write_manifest "$2" 0123456789abcdef unit "$UNIT_STORAGE_LEVEL" "$UNIT_AUTH_LEVEL" > "$1/manifest.env"
    resum "$1"
}

resum() {
    (cd "$1" && if [ -f storage-xattrs.jsonl ]; then sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env; else sha256sum database.dump storage.tar.gz manifest.env; fi > SHA256SUMS)
}

# --- Fingerprint -------------------------------------------------------------

SALT=00112233445566778899aabbccddeeff
cat > "$SECRETS" <<'EOF'
JWT_SECRET=jwt-secret-value
ANON_KEY=anon.key.value
TIVIO_SECRET_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
POSTGRES_PASSWORD=first-password
EOF
# Known answer: HMAC-SHA256 keyed with the salt over "KEY=value\n" for
# JWT_SECRET, ANON_KEY, TIVIO_SECRET_KEY (checked with Python's hmac too).
expected="v1:$SALT:871881ceaf5d98a3fc019281970a3d8e07b38ddb7925300bb0a08e247fb32aa2"
fingerprint=$(tivio_key_fingerprint "$SALT")
[ "$fingerprint" = "$expected" ] && pass "fingerprint known answer" || fail "fingerprint known answer: $fingerprint"

case "$fingerprint" in
    *jwt-secret-value*|*anon.key.value*|*0123456789abcdef0123456789abcdef0123*) fail "fingerprint contains a secret" ;;
    *) pass "fingerprint does not contain the secrets" ;;
esac

other_salt=$(tivio_key_fingerprint ffeeddccbbaa99887766554433221100)
[ "${other_salt##*:}" != "${fingerprint##*:}" ] && pass "another salt gives another fingerprint" || fail "salt has no effect"

for changed_key in JWT_SECRET ANON_KEY TIVIO_SECRET_KEY; do
    cp "$SECRETS" "$WORK/secrets.saved"
    envfile_set "$SECRETS" "$changed_key" "changed-value"
    if [ "$(tivio_key_fingerprint "$SALT")" != "$expected" ]; then
        pass "fingerprint covers $changed_key"
    else
        fail "fingerprint ignores $changed_key"
    fi
    cp "$WORK/secrets.saved" "$SECRETS"
done
# The database passwords are no data of a backup (roles live outside the
# dumped schemas): a backup restores into an installation with others.
for db_password in POSTGRES_PASSWORD TIVIO_DB_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD; do
    envfile_set "$SECRETS" "$db_password" other-password
    [ "$(tivio_key_fingerprint "$SALT")" = "$expected" ] && pass "fingerprint ignores $db_password (not in the data)" || fail "fingerprint covers $db_password"
done

envfile_set "$SECRETS" TIVIO_SECRET_KEY generate-me
expect_die "fingerprint refuses a missing secret" "TIVIO_SECRET_KEY is not configured" tivio_key_fingerprint "$SALT"
expect_die "fingerprint refuses a bad salt" "invalid key fingerprint salt" tivio_key_fingerprint "not-hex"

# The pgsodium root key is deliberately not covered: no backed-up data may
# depend on it.
if grep -Eil 'pgsodium|vault\.' "$REPO"/database/migrations/*.sql >/dev/null 2>&1; then
    fail "a migration uses pgsodium or Vault: the key fingerprint (aio/lib/backup.sh) must cover the pgsodium root key"
else
    pass "no migration uses pgsodium or Vault"
fi
case " $TIVIO_BACKUP_SCHEMAS " in
    *" vault "*|*" pgsodium "*) fail "the backup holds pgsodium-encrypted schemas" ;;
    *) pass "the backup schemas hold no pgsodium/Vault data" ;;
esac
# Root sessions never travel with a backup; the Root account does.
case " $TIVIO_BACKUP_SKIP_DATA " in
    *" tivio_private.root_sessions "*) pass "the backup leaves out the Root sessions" ;;
    *) fail "the backup would hold tivio_private.root_sessions" ;;
esac
case " $TIVIO_BACKUP_SKIP_DATA " in
    *" tivio_private.root_account "*) fail "the backup leaves out the Root account" ;;
    *) pass "the backup keeps the Root account" ;;
esac

# --- tivio_verify_backup -----------------------------------------------------

new_secrets
B="$WORK/backups/good"
make_backup "$B" 17
grep -q '^KEY_FINGERPRINT=v1:[0-9a-f]\{32\}:[0-9a-f]\{64\}$' "$B/manifest.env" && pass "manifest has a fingerprint" || fail "manifest fingerprint line"
grep -qx 'KEY_FINGERPRINT_KEYS=JWT_SECRET,ANON_KEY,TIVIO_SECRET_KEY' "$B/manifest.env" && pass "manifest names the fingerprint keys" || fail "manifest key list"
grep -qx 'FORMAT_VERSION=2' "$B/manifest.env" && pass "new backups have format 2" || fail "format version"
for secret_name in $TIVIO_SECRET_NAMES; do
    secret_value=$(envfile_get "$SECRETS" "$secret_name")
    if grep -Fq -- "$secret_value" "$B/manifest.env"; then
        fail "manifest contains $secret_name"
    fi
done
pass "manifest contains no secret value"

expect_ok "matching backup is accepted" verify_backup "$B" 17
expect_die "other migration count" "backup has 17 migrations, this database has 18" verify_backup "$B" 18
expect_die "unreadable current count" "cannot read the migration count" verify_backup "$B" ""

# Storage and GoTrue (Auth) migration levels: recorded by every new backup;
# a backup newer than this database is refused by the checks (before the
# tool changes anything), an older one is accepted (Storage and GoTrue run
# their missing migrations again at the start), one without the fields
# (made before they were recorded) is checked as before.
grep -qx "STORAGE_MIGRATION_LEVEL=$UNIT_STORAGE_LEVEL" "$B/manifest.env" && grep -qx "AUTH_MIGRATION_LEVEL=$UNIT_AUTH_LEVEL" "$B/manifest.env" &&
    pass "manifest records the Storage and Auth migration levels" || fail "manifest levels: $(cat "$B/manifest.env")"
expect_die "manifest: missing Storage level refused" "cannot read the Storage and Auth migration levels" tivio_write_manifest 17 abc unit "" 1
expect_die "manifest: invalid Auth level refused" "cannot read the Storage and Auth migration levels" tivio_write_manifest 17 abc unit 81 "v1"
expect_die "newer Storage schema is refused" "its Storage schema is at migration 81, this image migrates up to 60" verify_backup "$B" 17 60 "$UNIT_AUTH_LEVEL"
grep -q "Nothing was changed" "$WORK/err" && pass "newer Storage schema: the message says nothing was changed" || fail "newer Storage message: $(cat "$WORK/err")"
expect_die "newer Auth schema is refused" "its Auth schema is at migration 20250731150234, this image migrates up to 20250101000000" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" 20250101000000
expect_die "newer Auth schema is refused (shorter current version)" "its Auth schema is at migration" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" 99
expect_ok "same levels are accepted" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" "$UNIT_AUTH_LEVEL"
grep -q "migrations (17, Storage 81, Auth 20250731150234)" "$WORK/out" && pass "the OK line names the levels" || fail "OK line: $(cat "$WORK/out")"
expect_ok "older Storage schema is accepted" verify_backup "$B" 17 82 "$UNIT_AUTH_LEVEL"
expect_ok "older Auth schema is accepted" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" 20260101000000
expect_ok "older Auth schema is accepted (longer current version)" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" 120250731150234
expect_die "unknown image Storage level" "cannot read the Storage migration level of this image" verify_backup "$B" 17 "" "$UNIT_AUTH_LEVEL"
expect_die "unknown image Auth level" "cannot read the Auth migration level of this image" verify_backup "$B" 17 "$UNIT_STORAGE_LEVEL" ""
T="$WORK/backups/tampered"
rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^STORAGE_MIGRATION_LEVEL=.*/STORAGE_MIGRATION_LEVEL=8x/' "$T/manifest.env"
resum "$T"
expect_die "invalid Storage level in the manifest is refused" "invalid STORAGE_MIGRATION_LEVEL" verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
printf 'AUTH_MIGRATION_LEVEL=1\n' >> "$T/manifest.env"
resum "$T"
expect_die "duplicate Auth level is refused" "lists AUTH_MIGRATION_LEVEL more than once" verify_backup "$T" 17
# A backup made before the levels were recorded (every production backup
# so far): accepted as before, whatever this database's levels are (the
# tool requires them anyway, for the safety backup).
rm -rf "$T"; cp -R "$B" "$T"
sed -i '/^STORAGE_MIGRATION_LEVEL=/d; /^AUTH_MIGRATION_LEVEL=/d' "$T/manifest.env"
resum "$T"
expect_ok "backup without levels is accepted (as before)" verify_backup "$T" 17
grep -q "migrations (17) and key fingerprint" "$WORK/out" && pass "backup without levels: OK line as before" || fail "OK line without levels: $(cat "$WORK/out")"
expect_ok "backup without levels: any current level is accepted" verify_backup "$T" 17 1 1
expect_die "backup without levels: the Tivio count is still checked" "backup has 17 migrations, this database has 18" verify_backup "$T" 18

cp "$SECRETS" "$WORK/secrets.saved"
envfile_set "$SECRETS" JWT_SECRET "$(openssl rand -hex 32)"
expect_die "other JWT_SECRET" "backup was made with other secrets" verify_backup "$B" 17
cp "$WORK/secrets.saved" "$SECRETS"
envfile_set "$SECRETS" TIVIO_SECRET_KEY "$(openssl rand -hex 32)"
expect_die "other TIVIO_SECRET_KEY" "backup was made with other secrets" verify_backup "$B" 17
cp "$WORK/secrets.saved" "$SECRETS"

# A backup of a version before the fingerprint existed.
O="$WORK/backups/old"
mkdir -p "$O"
cp "$B/database.dump" "$B/storage.tar.gz" "$O/"
printf 'FORMAT_VERSION=1\nCREATED_AT=2026-11-01T00:00:00Z\nGIT_COMMIT=unknown\nMIGRATION_COUNT=17\n' > "$O/manifest.env"
resum "$O"
expect_die "backup without fingerprint is refused" "backup has no key fingerprint" verify_backup "$O" 17

# Damaged and crafted backups.
T="$WORK/backups/tampered"
cp -R "$B" "$T"
printf 'x' >> "$T/database.dump"
expect_die "changed dump fails the checksum" "backup checksums do not match" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^MIGRATION_COUNT=17$/MIGRATION_COUNT=18/' "$T/manifest.env"
expect_die "edited manifest fails the checksum" "backup checksums do not match" verify_backup "$T" 18

rm -rf "$T"; cp -R "$B" "$T"
sed -i '/^KEY_FINGERPRINT=/d; /^KEY_FINGERPRINT_KEYS=/d' "$T/manifest.env"
resum "$T"
expect_die "removed fingerprint is refused" "backup has no key fingerprint" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^KEY_FINGERPRINT_KEYS=.*/KEY_FINGERPRINT_KEYS=POSTGRES_PASSWORD/' "$T/manifest.env"
resum "$T"
expect_die "fingerprint over other keys is refused" "backup key fingerprint covers POSTGRES_PASSWORD" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i '/^KEY_FINGERPRINT_KEYS=/d' "$T/manifest.env"
resum "$T"
expect_die "fingerprint without its key list is refused" "backup key fingerprint covers nothing" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^KEY_FINGERPRINT=v1:/KEY_FINGERPRINT=v9:/' "$T/manifest.env"
resum "$T"
expect_die "unknown fingerprint version is refused" "invalid key fingerprint" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
printf 'MIGRATION_COUNT=17\n' >> "$T/manifest.env"
resum "$T"
expect_die "duplicate manifest key is refused" "lists MIGRATION_COUNT more than once" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=3/' "$T/manifest.env"
resum "$T"
expect_die "other format is refused" "unsupported backup format: 3" verify_backup "$T" 17

# Format 2 carries the Storage attributes; format 1 (without them) is
# still restored, and the restore repairs them from the database.
TIVIO_BACKUP_HAS_XATTRS=unset
verify_backup "$B" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = yes ] && pass "format 2: attributes are restored" || fail "format 2: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=1/' "$T/manifest.env"
resum "$T"
TIVIO_BACKUP_HAS_XATTRS=unset
verify_backup "$T" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = no ] && pass "format 1 (no attributes) is accepted" || fail "format 1: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
printf 'stray\n' > "$T/storage-xattrs.jsonl"
TIVIO_BACKUP_HAS_XATTRS=unset
verify_backup "$T" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = no ] && pass "format 1: an unlisted attributes file is ignored" || fail "format 1 with a stray file: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
resum "$T"
expect_die "format 1 manifest with format 2 files is refused" "backup format 1 does not match its files" verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
resum "$T"
expect_die "format 2 without the attributes file is refused" "backup format 2 does not match its files" verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
printf 'x' >> "$T/storage-xattrs.jsonl"
expect_die "changed attributes file fails the checksum" "backup checksums do not match" verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
ln -s "$B/storage-xattrs.jsonl" "$T/storage-xattrs.jsonl"
expect_die "symlinked attributes file is refused" "backup is missing storage-xattrs.jsonl" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
printf 'secret\n' > "$WORK/outside"
(cd "$T" && sha256sum database.dump storage.tar.gz manifest.env ../../outside > SHA256SUMS)
expect_die "SHA256SUMS with other files is refused" "must list exactly" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage.tar.gz"
ln -s "$B/storage.tar.gz" "$T/storage.tar.gz"
expect_die "symlinked backup file is refused" "backup is missing storage.tar.gz" verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
rm "$T/database.dump"
expect_die "missing dump is refused" "backup is missing database.dump" verify_backup "$T" 17
expect_die "missing directory is refused" "backup directory not found" verify_backup "$WORK/backups/none" 17


# --- The stage: every file read once, checks and restore on the copy ---------

READ_LOG="$WORK/reads"
: > "$READ_LOG"
verify_backup "$B" 17 >/dev/null
tivio_check_storage_archive "$STAGE" >/dev/null
unset READ_LOG
reads=$(sort "$WORK/reads" | tr '\n' ' ')
[ "$reads" = "SHA256SUMS database.dump manifest.env storage-xattrs.jsonl storage.tar.gz " ] &&
    pass "stage: every backup file is read exactly once" || fail "stage: reads: $reads"
for staged in database.dump storage.tar.gz storage-xattrs.jsonl manifest.env SHA256SUMS; do
    cmp -s "$B/$staged" "$STAGE/$staged" || fail "stage: $staged differs from the backup"
done
pass "stage: the copies match the checked files"
# A file swapped in the backup after the check: the stage keeps what was
# checked, and everything later reads the stage.
cp "$B/storage.tar.gz" "$WORK/archive.saved"
node "$MAKE_TAR" '[{"name":"./evil","type":"symlink","link":"/etc/shadow"}]' > "$B/storage.tar.gz"
expect_ok "stage: a file swapped after the check does not reach the checks" tivio_check_storage_archive "$STAGE"
cmp -s "$WORK/archive.saved" "$STAGE/storage.tar.gz" && pass "stage: the staged archive is the checked one" || fail "stage: staged archive changed"
cp "$WORK/archive.saved" "$B/storage.tar.gz"
expect_die "stage is required" "no staging directory" tivio_verify_backup "$B" 17 "$WORK/no-stage"

# --- The Storage archive: only files and directories --------------------------

XATTRS_HEADER='{"format":"tivio-storage-xattrs","version":1}'
# archive_case NAME PATTERN ENTRIES [XATTRS]: a backup whose archive holds
# ENTRIES (tests/lib/make-tar.js) passes verify_backup; the archive check
# dies with PATTERN (empty: succeeds). XATTRS: the attributes file (default:
# a header only); "format1" drops it.
archive_case() {
    case_name=$1
    case_pattern=$2
    rm -rf "$T"; cp -R "$B" "$T"
    node "$MAKE_TAR" "$3" > "$T/storage.tar.gz"
    if [ "${4:-}" = format1 ]; then
        rm "$T/storage-xattrs.jsonl"
        sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=1/' "$T/manifest.env"
    else
        printf '%s\n' "${4:-$XATTRS_HEADER}" > "$T/storage-xattrs.jsonl"
    fi
    resum "$T"
    verify_backup "$T" 17 >/dev/null
    if [ -z "$case_pattern" ]; then
        expect_ok "$case_name" tivio_check_storage_archive "$STAGE"
    else
        expect_die "$case_name" "$case_pattern" tivio_check_storage_archive "$STAGE"
    fi
}
OTHER="holds something other than plain files and directories"
LONG=$(printf 'n%.0s' $(seq 1 150))
for format in 2 format1; do
    extra=""
    [ "$format" = 2 ] || extra=format1
    archive_case "archive ($format): files and directories pass" "" '[{"name":"./","type":"dir"},{"name":"./d/","type":"dir"},{"name":"./d/f","content":"x"}]' $extra
    archive_case "archive ($format): symbolic link refused" "$OTHER" '[{"name":"./d/","type":"dir"},{"name":"./d/l","type":"symlink","link":"/config/secrets.env"}]' $extra
    archive_case "archive ($format): hard link refused" "$OTHER" '[{"name":"./f","content":"x"},{"name":"./h","type":"hardlink","link":"./f"}]' $extra
    archive_case "archive ($format): FIFO refused" "$OTHER" '[{"name":"./p","type":"fifo"}]' $extra
    archive_case "archive ($format): character device refused" "$OTHER" '[{"name":"./c","type":"chardev"}]' $extra
    archive_case "archive ($format): block device refused" "$OTHER" '[{"name":"./b","type":"blockdev"}]' $extra
    archive_case "archive ($format): absolute path refused" "$OTHER" '[{"name":"/etc/cron.d/x","content":"x"}]' $extra
    archive_case "archive ($format): .. component refused" "$OTHER" '[{"name":"./d/../../x","content":"x"}]' $extra
    archive_case "archive ($format): .. in a pax path refused" "Storage archive" '[{"name":"../x","header":"pax","content":"x"}]' $extra
    archive_case "archive ($format): long names pass" "" "[{\"name\":\"./$LONG/v1\",\"content\":\"x\"}]" $extra
done
printf 'not gzip\n' > "$WORK/not-gzip"
rm -rf "$T"; cp -R "$B" "$T"; cp "$WORK/not-gzip" "$T/storage.tar.gz"; resum "$T"
verify_backup "$T" 17 >/dev/null
expect_die "archive: unreadable archive refused" "cannot be read" tivio_check_storage_archive "$STAGE"
# Every tar step counts (the name listing's status was once awk's).
verify_backup "$B" 17 >/dev/null
names_tar_fails() {
    tivio_storage_run() { case "$*" in "tar -tzf -") cat >/dev/null; return 2 ;; *) "$@" ;; esac; }
    tivio_check_storage_archive "$STAGE"
}
expect_die "archive: a failing name listing stops the restore" "cannot be read" names_tar_fails
listing_tar_fails() {
    tivio_storage_run() { case "$*" in "tar -tvzf -") cat >/dev/null; return 2 ;; *) "$@" ;; esac; }
    tivio_check_storage_archive "$STAGE"
}
expect_die "archive: a failing verbose listing stops the restore" "cannot be read" listing_tar_fails
# The attributes file must name regular files of the archive, exactly.
archive_case "archive: attributes of a file in the archive pass" "" '[{"name":"./a.png","content":"x"}]' \
    "$XATTRS_HEADER
{\"path\":\"a.png\",\"xattrs\":{\"user.a\":\"eA==\"}}"
archive_case "archive: attributes of a missing file refused" "is invalid; nothing was changed" '[{"name":"./a.png","content":"x"}]' \
    "$XATTRS_HEADER
{\"path\":\"b.png\",\"xattrs\":{\"user.a\":\"eA==\"}}"
grep -q 'names no regular file of its archive: "b.png"' "$WORK/err" && pass "archive: the message names the object path" || fail "archive: message: $(cat "$WORK/err")"
# Object names with a line break: backed up and restored like any other.
archive_case "archive: a name with a line break passes, with its attributes" "" '[{"name":"./d/","type":"dir"},{"name":"./d/a\nb.png/v1","content":"x"}]' \
    "$XATTRS_HEADER
{\"path\":\"d/a\\nb.png/v1\",\"xattrs\":{\"user.a\":\"eA==\"}}"

# tar's listings as busybox prints them: a line break in a name continues on
# the next line; that line has no mode string and carries no type.
expect_problem() {
    printf '%s\n' "$2" > "$WORK/listing"
    printf '%s\n' "$3" > "$WORK/names"
    got=$(tivio_storage_listing_problem "$WORK/listing" "$WORK/names")
    [ "$got" = "$4" ] && pass "listing: $1" || fail "listing: $1: got [$got], expected [$4]"
}
D='0/0 3 2026-11-29 12:00:00'
expect_problem "files and directories" "drwxr-xr-x $D ./
-rw-r--r-- $D ./a" "./
./a" ""
expect_problem "a name with a line break" "drwxr-xr-x $D ./
-rw-r--r-- $D ./a
b.png/v1" "./
./a
b.png/v1" ""
expect_problem "set-id and sticky modes are files and directories" "-rwsr-sr-x $D ./s
drwxrwxrwt $D ./t/" "./s
./t/" ""
expect_problem "symbolic link" "lrwxrwxrwx $D ./l -> /etc/shadow" "./l" "type"
expect_problem "busybox hard link" "-rw-r--r-- $D ./h -> ./f" "./h" "link"
expect_problem "hard link behind a line break" "-rw-r--r-- $D ./h
x -> ./f" "./h
x" "link"
expect_problem "GNU hard link" "hrw-r--r-- root/root 0 2026-11-29 12:00 ./h link to ./f" "./h" "type"
expect_problem "FIFO" "prw-r--r-- $D ./p" "./p" "type"
expect_problem "FIFO with a line break in its owner" "prw-r--r-- a
b/0 0 2026-11-29 12:00:00 ./p" "./p" "type"
expect_problem "device" "crw-r--r-- $D ./c" "./c" "type"
expect_problem "a listing that starts with no entry" "garbage" "" "listing"
expect_problem "absolute path" "-rw-r--r-- $D /etc/x" "/etc/x" "path"
expect_problem ".. component" "-rw-r--r-- $D ./a/../../x" "./a/../../x" "path"
expect_problem ".. after a line break" "-rw-r--r-- $D ./a
../x" "./a
../x" "path"

# The extraction: empties the directory, no set-id bits, readable
# directories, root 0750, and refuses links that got through (exit 3).
mkdir -p "$TIVIO_STORAGE_DIR/old"
printf 'old' > "$TIVIO_STORAGE_DIR/old/file"
# The archive comes from make-tar.js (modes as written, whoever runs this:
# tar itself could not read a directory of mode 0000 as a normal user).
mkdir -p "$WORK/extract-stage"
node "$MAKE_TAR" '[{"name":"./","type":"dir"},{"name":"./locked/","type":"dir"},{"name":"./locked/inner/","type":"dir","mode":0},{"name":"./locked/inner/f","content":"x"},{"name":"./setid","content":"x","mode":3565}]' > "$WORK/extract-stage/storage.tar.gz"
if tivio_extract_storage_archive "$WORK/extract-stage" 2> "$WORK/err"; then
    if [ ! -e "$TIVIO_STORAGE_DIR/old" ] && [ -f "$TIVIO_STORAGE_DIR/locked/inner/f" ] &&
        [ "$(stat -c %a "$TIVIO_STORAGE_DIR")" = 750 ] && [ "$(stat -c %a "$TIVIO_STORAGE_DIR/setid")" = 755 ] &&
        [ "$(stat -c %A "$TIVIO_STORAGE_DIR/locked/inner" | cut -c1-4)" = drwx ]; then
        pass "extract: replaces the files, resets the modes"
    else
        fail "extract: result: $(ls -laR "$TIVIO_STORAGE_DIR")"
    fi
else
    fail "extract: $(cat "$WORK/err")"
fi
mkdir -p "$WORK/link-src"
ln -s /etc/hostname "$WORK/link-src/l"
tar -czf "$WORK/extract-stage/storage.tar.gz" -C "$WORK/link-src" .
if tivio_extract_storage_archive "$WORK/extract-stage" 2> "$WORK/err"; then
    fail "extract: a link in the archive was accepted"
elif grep -q "contain links or special files; the Storage directory was emptied" "$WORK/err" && [ -z "$(ls -A "$TIVIO_STORAGE_DIR")" ]; then
    pass "extract: links that got through are refused, nothing stays behind"
else
    fail "extract: link: $(cat "$WORK/err")"
fi

# --- Round 1: bounded reads, free space, tar headers read like tar ----------

# tivio_backup_read opens the file once and copies exactly its size: a link
# (to /dev/zero: endless) is refused at once, a file of another size than
# the caller saw is refused.
ln -s /dev/zero "$WORK/zero-link"
if ( tivio_backup_read "$WORK/zero-link" 100 ) > "$WORK/out" 2> "$WORK/err"; then
    fail "bounded read: a link to /dev/zero was read"
elif grep -q "not a regular file of the backup" "$WORK/err" && [ ! -s "$WORK/out" ]; then
    pass "bounded read: a link to /dev/zero is refused, nothing copied"
else
    fail "bounded read: link: $(cat "$WORK/err")"
fi
printf '12345' > "$WORK/five"
expect_die "bounded read: a file that changed size is refused" "changed during the restore" tivio_backup_read "$WORK/five" 4
[ "$(tivio_backup_read "$WORK/five" 5)" = 12345 ] && pass "bounded read: copies the file" || fail "bounded read: copy"
mkdir -p "$WORK/linkdir-target"
printf 'x' > "$WORK/linkdir-target/f"
ln -s "$WORK/linkdir-target" "$WORK/linkdir"
[ "$(tivio_backup_read "$WORK/linkdir/f" 1)" = x ] && pass "bounded read: a backup directory reached through a link is fine" ||
    fail "bounded read: linked directory refused"
# The stage needs room for the copy: checked before copying (df).
NOSPACE_STAGE=$(mktemp -d "$WORK/stage.XXXXXX")
no_space() {
    df() { printf 'Filesystem 1024-blocks Used Available Capacity Mounted\nx 100 99 1 99%% /\n'; }
    tivio_verify_backup "$B" 17 "$NOSPACE_STAGE"
}
expect_die "free space: a stage without room is refused before copying" "not enough free space for a copy of the backup" no_space
[ -z "$(ls -A "$NOSPACE_STAGE")" ] && pass "free space: nothing was copied" || fail "free space: stage has $(ls -A "$NOSPACE_STAGE")"
# A file grown between the space check and the copy (a sparse truncate -s
# costs nothing on the backup disk): its size is read once, so the copy is
# refused at the open and nothing beyond the checked size is written.
G="$WORK/backups/growing"
rm -rf "$G"; cp -R "$B" "$G"
GROW_STAGE=$(mktemp -d "$WORK/stage.XXXXXX")
dump_size=$(tivio_file_size "$G/database.dump")
grow_between() {
    tivio_require_space() { truncate -s 64M "$G/database.dump"; }
    tivio_verify_backup "$G" 17 "$GROW_STAGE"
}
expect_die "grow: a file grown after the space check is refused" "changed during the restore" grow_between
staged_size=$(tivio_file_size "$GROW_STAGE/database.dump" 2>/dev/null || echo 0)
[ "$staged_size" -le "$dump_size" ] && pass "grow: nothing beyond the checked size was written ($staged_size bytes)" ||
    fail "grow: $staged_size bytes written, checked size $dump_size"
rm -rf "$G" "$GROW_STAGE"


# Headers that busybox and GNU tar read differently, or that hide entries
# from a reader that stops early: refused.
REFUSED="refusing to restore it"
archive_case "tar: a symbolic link after a single zero block refused" "$REFUSED" '[{"name":"./a","content":"x"},{"raw":"zero"},{"name":"./l","type":"symlink","link":"/etc"}]'
archive_case "tar: data after the end of the archive refused" "$REFUSED" '[{"name":"./a","content":"x"},{"raw":"zero"},{"raw":"zero"},{"raw":"data","content":"junk"}]'
archive_case "tar: pax path then GNU long name refused" "$REFUSED" '[{"raw":"pax","records":{"path":"./ok"}},{"raw":"longname","name":"../evil"},{"name":"short","content":"x"}]'
archive_case "tar: GNU long name then pax path refused" "$REFUSED" '[{"raw":"longname","name":"../evil"},{"raw":"pax","records":{"path":"./ok"}},{"name":"short","content":"x"}]'
archive_case "tar: two long names for one entry refused" "$REFUSED" '[{"raw":"longname","name":"./a"},{"raw":"longname","name":"./b"},{"name":"short","content":"x"}]'
archive_case "tar: a pax size record refused" "Storage archive of the backup" '[{"raw":"pax","records":{"size":"0"}},{"name":"./s","content":"hello"}]'
archive_case "tar: a prefix in an old-GNU header refused" "$REFUSED" '[{"name":"f","prefix":"../x","content":"x"}]'
archive_case "tar: a POSIX prefix is part of the name" "" '[{"name":"f","prefix":"pre","magic":"posix","content":"x"}]' \
    "$XATTRS_HEADER
{\"path\":\"pre/f\",\"xattrs\":{\"user.a\":\"eA==\"}}"
archive_case "tar: base-256 sizes are read exactly" "" '[{"name":"./big","content":"hello","size256":true},{"name":"./after","content":"y"}]' \
    "$XATTRS_HEADER
{\"path\":\"after\",\"xattrs\":{\"user.a\":\"eA==\"}}"
# --- Writing a backup and replacing the database -----------------------------

tivio_backup_write() { cat > "$1"; }
REAL_OPENSSL=$(command -v openssl)
export REAL_OPENSSL
FAKEBIN="$WORK/fakebin"
mkdir -p "$FAKEBIN"
# openssl that fails for the fingerprint salt only (rand -hex 16).
cat > "$FAKEBIN/openssl" <<'FAKE'
#!/bin/sh
case "$*" in
    "rand -hex 16") exit 1 ;;
esac
exec "$REAL_OPENSSL" "$@"
FAKE
chmod +x "$FAKEBIN/openssl"

if ( PATH="$FAKEBIN:$PATH"; tivio_write_output "$WORK/failed-manifest.env" tivio_write_manifest 17 abc unit 81 20250731150234 ) 2>/dev/null; then
    fail "write_output: a manifest step that exits reports success"
else
    pass "write_output: a manifest step that exits fails the write"
fi
if ( tivio_write_output "$WORK/false.out" false ); then fail "write_output: failing command reports success"; else pass "write_output: failing command fails the write"; fi
tivio_write_output "$WORK/good-manifest.env" tivio_write_manifest 17 abc unit 81 20250731150234 &&
    grep -q '^KEY_FINGERPRINT=v1:' "$WORK/good-manifest.env" && pass "write_output: manifest written" || fail "write_output: manifest"
if ( tivio_read_input "$WORK/missing-file" cat ) >/dev/null 2>&1; then fail "read_input: unreadable file reports success"; else pass "read_input: unreadable file fails"; fi

W="$WORK/backups/written"
make_backup "$W" 17
expect_ok "check_written: complete backup" tivio_check_written "$W"
: > "$W/manifest.env"
expect_die "check_written: empty manifest" "manifest.env is empty" tivio_check_written "$W"
printf 'FORMAT_VERSION=2\n' > "$W/manifest.env"
expect_die "check_written: manifest without fingerprint" "has no key fingerprint" tivio_check_written "$W"
make_backup "$W" 17
sed -i '/^AUTH_MIGRATION_LEVEL=/d' "$W/manifest.env"
expect_die "check_written: manifest without the Auth level" "has no AUTH_MIGRATION_LEVEL" tivio_check_written "$W"

# tivio_level_newer: decimal comparison of any length.
level_case() {
    if tivio_level_newer "$1" "$2"; then level_got=yes; else level_got=no; fi
    [ "$level_got" = "$3" ] && pass "level_newer $1 $2: $3" || fail "level_newer $1 $2: got $level_got, expected $3"
}
level_case 81 60 yes
level_case 60 81 no
level_case 81 81 no
level_case 100 99 yes
level_case 99 100 no
level_case 007 7 no
level_case 0 0 no
level_case 1 0 yes
level_case 20250731150234 20250101000000 yes
level_case 20250101000000 20250731150234 no

# tivio_upstream_migration_level: the query of each table, empty when the
# table does not exist.
upstream_level() {
    (
        tivio_psql() {
            case "$*" in
                *to_regclass*) printf '%s\n' "$LEVEL_EXISTS" ;;
                *) printf '%s\n' "$*" > "$WORK/level-query"; printf '42\n' ;;
            esac
        }
        tivio_upstream_migration_level postgres "$1"
    )
}
LEVEL_EXISTS=t
[ "$(upstream_level storage)" = 42 ] && grep -q 'max(id::text::numeric).*from storage.migrations' "$WORK/level-query" &&
    pass "upstream level: Storage reads storage.migrations" || fail "upstream level storage: $(cat "$WORK/level-query")"
[ "$(upstream_level auth)" = 42 ] && grep -q 'max(version::text::numeric).*from auth.schema_migrations' "$WORK/level-query" &&
    pass "upstream level: Auth reads auth.schema_migrations" || fail "upstream level auth: $(cat "$WORK/level-query")"
LEVEL_EXISTS=f
[ -z "$(upstream_level storage)" ] && pass "upstream level: empty without the table" || fail "upstream level: missing table"

# tivio_replace_database: COMMIT only after the whole dump was read.
replace_with() {
    FAKE_RESTORE=$1
    FAKE_PSQL=$2
    (
        tivio_pg_tool() {
            [ "$1 $2" = "pg_restore --data-only" ] || exit 9
            cat > /dev/null
            printf 'COPY public.addons FROM stdin;\n'
            [ "$FAKE_RESTORE" = ok ]
        }
        tivio_psql() {
            cat > "$WORK/psql-input"
            [ "$FAKE_PSQL" = ok ]
        }
        printf 'dump' | tivio_replace_database postgres
    )
}
if replace_with ok ok && [ "$(head -n 1 "$WORK/psql-input")" = "BEGIN;" ] && [ "$(tail -n 1 "$WORK/psql-input")" = "COMMIT;" ] &&
    grep -q 'TRUNCATE TABLE' "$WORK/psql-input"; then
    pass "replace_database: BEGIN, TRUNCATE, data, COMMIT in one session"
else
    fail "replace_database: success path: $(cat "$WORK/psql-input")"
fi
if replace_with fail ok; then
    fail "replace_database: failing pg_restore reports success"
elif grep -q COMMIT "$WORK/psql-input"; then
    fail "replace_database: COMMIT sent after a failing pg_restore"
else
    pass "replace_database: failing pg_restore sends no COMMIT (rollback) and fails"
fi
if replace_with ok fail; then fail "replace_database: failing psql reports success"; else pass "replace_database: failing psql fails"; fi

# --- tivio restore (the tool of the container) stops before its first change --

# The tool (aio/rootfs/usr/local/lib/tivio-aio/tool) runs here with a stub of
# common.sh: /config, /run/tivio and the shared files are directories of
# this test, psql and storage-xattrs.js dump/apply/repair answer from stubs
# (the migration count from $FAKE_COUNT, the Storage and Auth migration
# levels from $FAKE_STORAGE_LEVEL and $FAKE_AUTH_LEVEL; archive and check
# are the real
# storage-xattrs.js), and the s6 programs, pg_dump and pg_restore are fake
# commands. Every call that is not a pure read is recorded in $FAKE_LOG.
T="$WORK/aio"
TOOLBIN="$T/bin"
mkdir -p "$T/config/backups" "$T/config/storage/stub" "$T/run" "$T/share/assets/avatars" "$TOOLBIN"
cp -R "$REPO/aio/lib" "$T/share/lib"
cat > "$T/common.sh" <<STUB
TIVIO_CONFIG="$T/config"
TIVIO_SHARE="$T/share"
TIVIO_RUN="$T/run"
TIVIO_RUNTIME_ENV="$T/run/runtime.env"
TIVIO_IMAGE_LEVELS="$T/image-levels.env"
PATH="$TOOLBIN:\$PATH"
die() { echo "tivio-aio: error: \$*" >&2; exit 1; }
info() { echo "tivio-aio: \$*"; }
. "\$TIVIO_SHARE/lib/env.sh"
. "\$TIVIO_SHARE/lib/secrets.sh"
. "\$TIVIO_SHARE/lib/instance.sh"
load_runtime_env() { . "\$TIVIO_RUNTIME_ENV"; }
tivio_psql() {
    case "\$*" in
        *"select count(*) from tivio_migrations.schema_migrations") echo "psql count" >> "\$FAKE_LOG"; echo "\$FAKE_COUNT" ;;
        *to_regclass*)
            echo "psql level" >> "\$FAKE_LOG"
            # FAKE_LEVEL_FAIL=storage.migrations|auth.schema_migrations: psql
            # fails for that table.
            if [ -n "\${FAKE_LEVEL_FAIL:-}" ]; then
                case "\$*" in *"\$FAKE_LEVEL_FAIL"*) return 1 ;; esac
            fi
            echo t
            ;;
        *"from storage.migrations "*) echo "psql level" >> "\$FAKE_LOG"; echo "\$FAKE_STORAGE_LEVEL" ;;
        *"from auth.schema_migrations "*) echo "psql level" >> "\$FAKE_LOG"; echo "\$FAKE_AUTH_LEVEL" ;;
        *) echo "psql other" >> "\$FAKE_LOG"; cat > /dev/null ;;
    esac
}
storage_xattrs() {
    echo "storage-xattrs \$1" >> "\$FAKE_LOG"
    case "\$1" in
        archive) node "$REPO/aio/lib/storage-xattrs.js" archive ;;
        check)
            [ "\${FAKE_XATTRS_CHECK:-ok}" = ok ] || { echo "storage-xattrs: line 2 of the Storage metadata of the backup has an invalid path" >&2; return 1; }
            node "$REPO/aio/lib/storage-xattrs.js" check
            ;;
        dump) printf '%s\n' '{"format":"tivio-storage-xattrs","version":1}' ;;
        *) cat > /dev/null ;;
    esac
}
STUB
sed "s|^\. /usr/local/lib/tivio-aio/common\.sh\$|. $T/common.sh|" \
    "$REPO/aio/rootfs/usr/local/lib/tivio-aio/tool" > "$T/tool"
grep -q "^\. $T/common.sh\$" "$T/tool" || fail "tool: common.sh line not found"
# The fake commands: root for the tool, every service up, the user changes
# of s6 left out (the test runs as one user).
cat > "$TOOLBIN/id" <<'FAKE'
#!/bin/sh
if [ "$*" = "-u" ]; then echo 0; exit 0; fi
PATH=${PATH#*:} exec id "$@"
FAKE
printf '#!/bin/sh\necho "true true"\n' > "$TOOLBIN/s6-svstat"
printf '#!/bin/sh\necho "s6-rc $*" >> "$FAKE_LOG"\n' > "$TOOLBIN/s6-rc"
cat > "$TOOLBIN/s6-applyuidgid" <<'FAKE'
#!/bin/sh
while [ $# -gt 0 ]; do
    case "$1" in
        -u|-g|-G) shift 2 ;;
        *) break ;;
    esac
done
exec "$@"
FAKE
printf '#!/bin/sh\nshift\nexec "$@"\n' > "$TOOLBIN/s6-setuidgid"
printf '#!/bin/sh\necho pg_dump >> "$FAKE_LOG"\necho "PGDMP fake dump"\n' > "$TOOLBIN/pg_dump"
printf '#!/bin/sh\necho pg_restore >> "$FAKE_LOG"\ncat > /dev/null\necho "-- fake"\n' > "$TOOLBIN/pg_restore"
chmod +x "$TOOLBIN"/*
FAKE_COUNT=17
FAKE_STORAGE_LEVEL=$UNIT_STORAGE_LEVEL
FAKE_AUTH_LEVEL=$UNIT_AUTH_LEVEL
FAKE_LOG="$WORK/tool.log"
export FAKE_COUNT FAKE_STORAGE_LEVEL FAKE_AUTH_LEVEL FAKE_LOG
# Calls of a restore that change nothing: the migration count and levels
# and the checks of the staged Storage archive and metadata.
READ_ONLY_CALLS='^(psql count|psql level|storage-xattrs (archive|check))$'

# The secrets of this installation ($SECRETS) and its settings as init
# writes them (runtime.env).
SECRETS="$T/secrets.env"
cp "$REPO/aio/defaults.env" "$SECRETS"
tivio_fill_secrets "$SECRETS"
write_runtime_env() {
    {
        printf "POSTGRES_DB='postgres'\nTIVIO_PROXY_MODE='external'\nSUPABASE_PUBLIC_URL='https://tivio.example.test'\n"
        for runtime_key in $TIVIO_SECRET_NAMES; do
            printf "%s='%s'\n" "$runtime_key" "$(envfile_get "$SECRETS" "$runtime_key")"
        done
    } > "$T/run/runtime.env"
}
write_runtime_env
printf 'old\n' > "$T/config/storage/stub/old.png"
make_backup "$T/config/backups/tivio-unit" 17
# image_levels STORAGE AUTH: this image's levels (image-levels.env).
image_levels() {
    printf 'STORAGE_MIGRATION_LEVEL=%s\nAUTH_MIGRATION_LEVEL=%s\n' "$1" "$2" > "$T/image-levels.env"
}
image_levels "$UNIT_STORAGE_LEVEL" "$UNIT_AUTH_LEVEL"

# tool ARG...: the tool, its output in $WORK/out and $WORK/err.
tool() {
    sh "$T/tool" "$@" > "$WORK/out" 2> "$WORK/err"
}
config_state() {
    { cat "$T/run/runtime.env"; ls -A "$T/config/backups"; find "$T/config/storage" | sort; } | sha256sum
}

# run_restore NAME PATTERN COUNT ARG...: tivio restore fails with PATTERN and
# nothing but read-only calls happened; settings, backups and Storage files
# are unchanged.
run_restore() {
    run_name=$1
    run_pattern=$2
    FAKE_COUNT=$3
    shift 3
    : > "$FAKE_LOG"
    state_before=$(config_state)
    if tool restore "$@"; then
        fail "$run_name: restore succeeded"
        return
    fi
    grep -Fq -- "$run_pattern" "$WORK/err" || { fail "$run_name: unexpected message: $(cat "$WORK/err")"; return; }
    unexpected=$(grep -Ev "$READ_ONLY_CALLS" "$FAKE_LOG" || true)
    [ -z "$unexpected" ] || { fail "$run_name: changing calls: $unexpected"; return; }
    [ "$(config_state)" = "$state_before" ] || { fail "$run_name: settings, backups or Storage files changed"; return; }
    pass "$run_name"
}

run_restore "tool: no --yes" "restore is destructive" 17 tivio-unit
run_restore "tool: migration count" "backup has 17 migrations, this database has 18" 18 tivio-unit --yes
cp "$SECRETS" "$WORK/secrets.saved"
envfile_set "$SECRETS" ANON_KEY "$(tivio_sign_token "$(envfile_get "$SECRETS" JWT_SECRET)" anon 1 2)"
write_runtime_env
run_restore "tool: other ANON_KEY" "backup was made with other secrets" 17 tivio-unit --yes
cp "$WORK/secrets.saved" "$SECRETS"
envfile_set "$SECRETS" TIVIO_SECRET_KEY generate-me
write_runtime_env
run_restore "tool: missing TIVIO_SECRET_KEY stops the restore" "TIVIO_SECRET_KEY is not configured" 17 tivio-unit --yes
cp "$WORK/secrets.saved" "$SECRETS"
write_runtime_env
mkdir -p "$T/config/backups/old"
cp "$O"/* "$T/config/backups/old/"
run_restore "tool: backup without fingerprint" "backup has no key fingerprint" 17 old --yes
# A backup made by a newer Storage or GoTrue than this image ships
# (image-levels.env): refused before any change, with the message naming
# the levels.
image_levels 60 "$UNIT_AUTH_LEVEL"
run_restore "tool: newer Storage schema" "its Storage schema is at migration 81, this image migrates up to 60" 17 tivio-unit --yes
image_levels "$UNIT_STORAGE_LEVEL" 20240101000000
run_restore "tool: newer Auth schema" "its Auth schema is at migration $UNIT_AUTH_LEVEL, this image migrates up to 20240101000000" 17 tivio-unit --yes
rm -f "$T/image-levels.env"
run_restore "tool: missing image-levels.env" "cannot read the migration levels of this image" 17 tivio-unit --yes
printf 'STORAGE_MIGRATION_LEVEL=81\n' > "$T/image-levels.env"
run_restore "tool: image-levels.env without the Auth level" "cannot read the migration levels of this image" 17 tivio-unit --yes
image_levels "$UNIT_STORAGE_LEVEL" "$UNIT_AUTH_LEVEL"
FAKE_AUTH_LEVEL=$UNIT_AUTH_LEVEL
FAKE_AUTH_LEVEL=""
run_restore "tool: unreadable Auth level" "cannot read the Auth migration level of this database" 17 tivio-unit --yes
FAKE_AUTH_LEVEL=$UNIT_AUTH_LEVEL
export FAKE_LEVEL_FAIL=storage.migrations
run_restore "tool: failing Storage level query" "cannot read the Storage migration level of this database" 17 tivio-unit --yes
unset FAKE_LEVEL_FAIL
# Also a backup without levels needs this database's levels (the safety
# backup records them): refused before the first change, not after the
# services were stopped.
rm -rf "$T/config/backups/nolevels"
cp -R "$T/config/backups/tivio-unit" "$T/config/backups/nolevels"
sed -i '/^STORAGE_MIGRATION_LEVEL=/d; /^AUTH_MIGRATION_LEVEL=/d' "$T/config/backups/nolevels/manifest.env"
resum "$T/config/backups/nolevels"
FAKE_STORAGE_LEVEL=""
run_restore "tool: backup without levels, unreadable Storage level" "cannot read the Storage migration level of this database" 17 nolevels --yes
FAKE_STORAGE_LEVEL=$UNIT_STORAGE_LEVEL
export FAKE_LEVEL_FAIL=auth.schema_migrations
run_restore "tool: backup without levels, failing Auth level query" "cannot read the Auth migration level of this database" 17 nolevels --yes
unset FAKE_LEVEL_FAIL
rm -rf "$T/config/backups/nolevels"
run_restore "tool: unknown option" "unknown restore option: --force" 17 tivio-unit --yes --force
run_restore "tool: missing backup" "backup directory not found" 17 missing --yes
# A Storage archive with anything but files and directories below its root
# stops tivio restore before the first change, in format 2 and 1.
# tool_archive NAME ENTRIES [format1]: such a backup of this installation.
tool_archive() {
    rm -rf "$T/config/backups/$1"
    cp -R "$T/config/backups/tivio-unit" "$T/config/backups/$1"
    node "$MAKE_TAR" "$2" > "$T/config/backups/$1/storage.tar.gz"
    if [ "${3:-}" = format1 ]; then
        rm "$T/config/backups/$1/storage-xattrs.jsonl"
        sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=1/' "$T/config/backups/$1/manifest.env"
    else
        printf '%s\n' "$XATTRS_HEADER" > "$T/config/backups/$1/storage-xattrs.jsonl"
    fi
    resum "$T/config/backups/$1"
}
for format in 2 format1; do
    extra=""
    [ "$format" = 2 ] || extra=format1
    tool_archive bad-symlink '[{"name":"./d/","type":"dir"},{"name":"./d/l","type":"symlink","link":"/etc/shadow"}]' $extra
    run_restore "tool ($format): archive with a symbolic link" "$OTHER" 17 bad-symlink --yes
    tool_archive bad-hardlink '[{"name":"./f","content":"x"},{"name":"./h","type":"hardlink","link":"./f"}]' $extra
    run_restore "tool ($format): archive with a hard link" "$OTHER" 17 bad-hardlink --yes
    tool_archive bad-fifo '[{"name":"./p","type":"fifo"}]' $extra
    run_restore "tool ($format): archive with a FIFO" "$OTHER" 17 bad-fifo --yes
    tool_archive bad-device '[{"name":"./c","type":"chardev"}]' $extra
    run_restore "tool ($format): archive with a device" "$OTHER" 17 bad-device --yes
    tool_archive bad-absolute '[{"name":"/etc/cron.d/x","content":"x"}]' $extra
    run_restore "tool ($format): archive with an absolute path" "$OTHER" 17 bad-absolute --yes
    tool_archive bad-dotdot '[{"name":"./d/../../x","content":"x"}]' $extra
    run_restore "tool ($format): archive with a .. component" "$OTHER" 17 bad-dotdot --yes
done
rm -rf "$T/config/backups"/bad-* "$T/config/backups/old"
[ -z "$(ls -A "$T/run" | grep '^restore\.' || true)" ] && pass "tool: the stage is removed after a refused restore" ||
    fail "tool: stage left behind: $(ls -A "$T/run")"

# An invalid storage-xattrs.jsonl (its checksum matches) stops the restore
# before the first change: no stop, no safety backup, no database or Storage
# change, settings unchanged.
: > "$FAKE_LOG"
state_before=$(config_state)
if FAKE_XATTRS_CHECK=fail tool restore tivio-unit --yes; then
    fail "tool: invalid Storage metadata: restore succeeded"
elif ! grep -q 'is invalid; nothing was changed' "$WORK/err"; then
    fail "tool: invalid Storage metadata: unexpected message: $(cat "$WORK/err")"
elif unexpected=$(grep -Ev "$READ_ONLY_CALLS" "$FAKE_LOG"); then
    fail "tool: invalid Storage metadata: changing calls: $unexpected"
elif [ "$(config_state)" != "$state_before" ]; then
    fail "tool: invalid Storage metadata: settings, backups or Storage files changed"
else
    pass "tool: invalid Storage metadata stops the restore before any change"
fi

# The accepted case gets past every check to the first change (stopping the
# services), writes the safety backup, then replaces the database (one
# pg_restore) and the Storage files; the doctor at the end fails without
# services.
: > "$FAKE_LOG"
tool restore tivio-unit --yes || true
if grep -q "OK  Backup checksums, format, migrations (17, Storage $UNIT_STORAGE_LEVEL, Auth $UNIT_AUTH_LEVEL) and key fingerprint" "$WORK/out" &&
    grep -q '^s6-rc -d change ' "$FAKE_LOG"; then
    pass "tool: matching backup passes the checks"
    grep -q '^storage-xattrs check$' "$FAKE_LOG" && pass "tool: the Storage metadata is checked" || fail "tool: no Storage metadata check"
    first_check=$(sed -n '/^storage-xattrs check$/=' "$FAKE_LOG" | head -n 1)
    first_stop=$(sed -n '/^s6-rc -d change /=' "$FAKE_LOG" | head -n 1)
    [ "${first_check:-0}" -gt 0 ] && [ "$first_check" -lt "$first_stop" ] &&
        pass "tool: every check comes before stopping the services" || fail "tool: a check after the stop: $(cat "$FAKE_LOG")"
    grep -q "^Safety backup written to $T/config/backups/tivio-" "$WORK/out" && pass "tool: a safety backup comes first" || fail "tool: no safety backup"
    grep -q '^pg_restore$' "$FAKE_LOG" && [ -f "$T/config/storage/stub/a.png" ] && [ ! -e "$T/config/storage/stub/old.png" ] &&
        pass "tool: matching backup replaces the database and the Storage files" || fail "tool: restore did not replace the data: $(cat "$WORK/err")"
    grep -q '^s6-rc -u change user$' "$FAKE_LOG" && pass "tool: the services start again" || fail "tool: services not started again"
else
    fail "tool: matching backup: $(cat "$WORK/err")"
fi

# Review I-1: this database's migration rows older than the backup (a
# restore of an older backup failed after the load; the services stay
# stopped): the safety backup, at the image's levels, is accepted.
FAKE_STORAGE_LEVEL=60
FAKE_AUTH_LEVEL=20240101000000
: > "$FAKE_LOG"
tool restore tivio-unit --yes || true
if grep -q "OK  Backup checksums, format, migrations (17, Storage $UNIT_STORAGE_LEVEL, Auth $UNIT_AUTH_LEVEL)" "$WORK/out" &&
    grep -q '^pg_restore$' "$FAKE_LOG"; then
    pass "tool: a backup above the database's rows but within the image's levels is restored"
else
    fail "tool: rollback after a failed restore of an older backup: $(cat "$WORK/err")"
fi
FAKE_STORAGE_LEVEL=$UNIT_STORAGE_LEVEL
FAKE_AUTH_LEVEL=$UNIT_AUTH_LEVEL

# tivio backup with a manifest step that fails: no backup is reported, the
# services start again.
: > "$FAKE_LOG"
if PATH="$FAKEBIN:$PATH" tool backup; then
    fail "tool: backup with a failing manifest step succeeded"
elif grep -q "Backup written" "$WORK/out"; then
    fail "tool: backup with a failing manifest step reports a backup"
elif grep -q "could not write the manifest" "$WORK/err" && grep -q '^s6-rc -u change user$' "$FAKE_LOG"; then
    pass "tool: backup with a failing manifest step exits non-zero"
else
    fail "tool: failing manifest step: unexpected message: $(cat "$WORK/err") $(cat "$FAKE_LOG")"
fi
# The same backup without the failure gets past tivio_check_written and
# starts the services again (the doctor afterwards fails without them).
: > "$FAKE_LOG"
ls "$T/config/backups" | sort > "$WORK/backups-before"
tool backup || true
if grep -q '^s6-rc -d change ' "$FAKE_LOG" && grep -q '^s6-rc -u change user$' "$FAKE_LOG" &&
    ! grep -q "incomplete\|could not write" "$WORK/err" && grep -q 'container health check failed' "$WORK/err"; then
    pass "tool: complete backup passes the written check"
else
    fail "tool: backup: $(cat "$WORK/err")"
fi
new_backup=$(ls "$T/config/backups" | sort | comm -13 "$WORK/backups-before" - | head -n 1)
if [ -n "$new_backup" ] && grep -qx "STORAGE_MIGRATION_LEVEL=$UNIT_STORAGE_LEVEL" "$T/config/backups/$new_backup/manifest.env" &&
    grep -qx "AUTH_MIGRATION_LEVEL=$UNIT_AUTH_LEVEL" "$T/config/backups/$new_backup/manifest.env"; then
    pass "tool: the backup records the Storage and Auth migration levels of the database"
else
    fail "tool: backup levels: ${new_backup:-no new backup}"
fi
# Without a readable level the backup fails before it stops anything or
# creates a backup directory: an empty level, and a failing query (psql).
# backup_refused NAME PATTERN: tivio backup (with the environment the
# caller set) fails with PATTERN, no service was stopped, no backup
# directory appeared.
backup_refused() {
    : > "$FAKE_LOG"
    ls "$T/config/backups" | sort > "$WORK/backups-before"
    if tool backup; then
        fail "$1: backup succeeded"
    elif ! grep -q "$2" "$WORK/err"; then
        fail "$1: unexpected message: $(cat "$WORK/err")"
    elif grep -q '^s6-rc ' "$FAKE_LOG"; then
        fail "$1: services were stopped or started: $(cat "$FAKE_LOG")"
    elif [ "$(ls "$T/config/backups" | sort)" != "$(cat "$WORK/backups-before")" ]; then
        fail "$1: a backup directory was created"
    else
        pass "$1"
    fi
}
FAKE_STORAGE_LEVEL=""
backup_refused "tool: backup without a Storage level stops before any change" "cannot read the Storage migration level of this database"
FAKE_STORAGE_LEVEL=$UNIT_STORAGE_LEVEL
export FAKE_LEVEL_FAIL=storage.migrations
backup_refused "tool: backup with a failing Storage level query stops before any change" "cannot read the Storage migration level of this database"
export FAKE_LEVEL_FAIL=auth.schema_migrations
backup_refused "tool: backup with a failing Auth level query stops before any change" "cannot read the Auth migration level of this database"
unset FAKE_LEVEL_FAIL

if [ "$failures" -ne 0 ]; then
    echo "unit-backup: $failures FAILED" >&2
    exit 1
fi
echo "unit-backup: OK"
