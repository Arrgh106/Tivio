#!/bin/sh
# Unit tests for the backup format (scripts/lib/backup.sh): the key
# fingerprint, every reason for a restore to stop, and that ./tivio restore
# stops before its first change. No containers: ./tivio runs against a fake
# docker command that answers the read-only calls and records all others.
# Needs openssl and sha256sum.
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-unit-backup.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

failures=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*" >&2; failures=$((failures + 1)); }

# --- The library with stub hooks ---------------------------------------------

die() {
    echo "Error: $*" >&2
    exit 1
}
. "$REPO/scripts/lib/env.sh"
. "$REPO/scripts/lib/secrets.sh"
. "$REPO/scripts/lib/backup.sh"

SECRETS="$WORK/secrets.env"
tivio_secret_value() { envfile_get "$SECRETS" "$1"; }
tivio_backup_read() { cat "$1"; }
tivio_backup_sums() { (cd "$1" && sha256sum -c SHA256SUMS >/dev/null 2>&1); }
tivio_psql() { die "tivio_psql is not used in these tests"; }
tivio_pg_tool() { die "tivio_pg_tool is not used in these tests"; }

new_secrets() {
    cp "$REPO/.env.example" "$SECRETS"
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
# dump, archive and attributes: the checks never look inside them).
make_backup() {
    mkdir -p "$1"
    printf 'PGDMP fake dump\n' > "$1/database.dump"
    printf 'fake archive\n' | gzip > "$1/storage.tar.gz"
    printf '{"format":"tivio-storage-xattrs","version":1}\n' > "$1/storage-xattrs.jsonl"
    tivio_write_manifest "$2" 0123456789abcdef unit > "$1/manifest.env"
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
envfile_set "$SECRETS" POSTGRES_PASSWORD other-password
[ "$(tivio_key_fingerprint "$SALT")" = "$expected" ] && pass "fingerprint ignores POSTGRES_PASSWORD (not in the data)" || fail "fingerprint covers POSTGRES_PASSWORD"

envfile_set "$SECRETS" TIVIO_SECRET_KEY generate-me
expect_die "fingerprint refuses a missing secret" "TIVIO_SECRET_KEY is not configured" tivio_key_fingerprint "$SALT"
expect_die "fingerprint refuses a bad salt" "invalid key fingerprint salt" tivio_key_fingerprint "not-hex"

# The pgsodium root key is deliberately not covered: no backed-up data may
# depend on it.
if grep -Eil 'pgsodium|vault\.' "$REPO"/database/migrations/*.sql >/dev/null 2>&1; then
    fail "a migration uses pgsodium or Vault: the key fingerprint (scripts/lib/backup.sh) must cover the pgsodium root key"
else
    pass "no migration uses pgsodium or Vault"
fi
case " $TIVIO_BACKUP_SCHEMAS " in
    *" vault "*|*" pgsodium "*) fail "the backup holds pgsodium-encrypted schemas" ;;
    *) pass "the backup schemas hold no pgsodium/Vault data" ;;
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

expect_ok "matching backup is accepted" tivio_verify_backup "$B" 17
expect_die "other migration count" "backup has 17 migrations, this database has 18" tivio_verify_backup "$B" 18
expect_die "unreadable current count" "cannot read the migration count" tivio_verify_backup "$B" ""

cp "$SECRETS" "$WORK/secrets.saved"
envfile_set "$SECRETS" JWT_SECRET "$(openssl rand -hex 32)"
expect_die "other JWT_SECRET" "backup was made with other secrets" tivio_verify_backup "$B" 17
cp "$WORK/secrets.saved" "$SECRETS"
envfile_set "$SECRETS" TIVIO_SECRET_KEY "$(openssl rand -hex 32)"
expect_die "other TIVIO_SECRET_KEY" "backup was made with other secrets" tivio_verify_backup "$B" 17
cp "$WORK/secrets.saved" "$SECRETS"

# A backup of the launcher before the fingerprint existed.
O="$WORK/backups/old"
mkdir -p "$O"
cp "$B/database.dump" "$B/storage.tar.gz" "$O/"
printf 'FORMAT_VERSION=1\nCREATED_AT=2026-11-01T00:00:00Z\nGIT_COMMIT=unknown\nMIGRATION_COUNT=17\n' > "$O/manifest.env"
resum "$O"
expect_die "backup without fingerprint is refused" "backup has no key fingerprint" tivio_verify_backup "$O" 17

# Damaged and crafted backups.
T="$WORK/backups/tampered"
cp -R "$B" "$T"
printf 'x' >> "$T/database.dump"
expect_die "changed dump fails the checksum" "backup checksums do not match" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^MIGRATION_COUNT=17$/MIGRATION_COUNT=18/' "$T/manifest.env"
expect_die "edited manifest fails the checksum" "backup checksums do not match" tivio_verify_backup "$T" 18

rm -rf "$T"; cp -R "$B" "$T"
sed -i '/^KEY_FINGERPRINT=/d; /^KEY_FINGERPRINT_KEYS=/d' "$T/manifest.env"
resum "$T"
expect_die "removed fingerprint is refused" "backup has no key fingerprint" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^KEY_FINGERPRINT_KEYS=.*/KEY_FINGERPRINT_KEYS=POSTGRES_PASSWORD/' "$T/manifest.env"
resum "$T"
expect_die "fingerprint over other keys is refused" "backup key fingerprint covers POSTGRES_PASSWORD" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i '/^KEY_FINGERPRINT_KEYS=/d' "$T/manifest.env"
resum "$T"
expect_die "fingerprint without its key list is refused" "backup key fingerprint covers nothing" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^KEY_FINGERPRINT=v1:/KEY_FINGERPRINT=v9:/' "$T/manifest.env"
resum "$T"
expect_die "unknown fingerprint version is refused" "invalid key fingerprint" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
printf 'MIGRATION_COUNT=17\n' >> "$T/manifest.env"
resum "$T"
expect_die "duplicate manifest key is refused" "lists MIGRATION_COUNT more than once" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=3/' "$T/manifest.env"
resum "$T"
expect_die "other format is refused" "unsupported backup format: 3" tivio_verify_backup "$T" 17

# Format 2 carries the Storage attributes; format 1 (without them) is
# still restored, and the restore repairs them from the database.
TIVIO_BACKUP_HAS_XATTRS=unset
tivio_verify_backup "$B" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = yes ] && pass "format 2: attributes are restored" || fail "format 2: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
sed -i 's/^FORMAT_VERSION=2$/FORMAT_VERSION=1/' "$T/manifest.env"
resum "$T"
TIVIO_BACKUP_HAS_XATTRS=unset
tivio_verify_backup "$T" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = no ] && pass "format 1 (no attributes) is accepted" || fail "format 1: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
printf 'stray\n' > "$T/storage-xattrs.jsonl"
TIVIO_BACKUP_HAS_XATTRS=unset
tivio_verify_backup "$T" 17 >/dev/null
[ "$TIVIO_BACKUP_HAS_XATTRS" = no ] && pass "format 1: an unlisted attributes file is ignored" || fail "format 1 with a stray file: TIVIO_BACKUP_HAS_XATTRS=$TIVIO_BACKUP_HAS_XATTRS"
resum "$T"
expect_die "format 1 manifest with format 2 files is refused" "backup format 1 does not match its files" tivio_verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
resum "$T"
expect_die "format 2 without the attributes file is refused" "backup format 2 does not match its files" tivio_verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
printf 'x' >> "$T/storage-xattrs.jsonl"
expect_die "changed attributes file fails the checksum" "backup checksums do not match" tivio_verify_backup "$T" 17
rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage-xattrs.jsonl"
ln -s "$B/storage-xattrs.jsonl" "$T/storage-xattrs.jsonl"
expect_die "symlinked attributes file is refused" "backup is missing storage-xattrs.jsonl" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
printf 'secret\n' > "$WORK/outside"
(cd "$T" && sha256sum database.dump storage.tar.gz manifest.env ../../outside > SHA256SUMS)
expect_die "SHA256SUMS with other files is refused" "must list exactly" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
rm "$T/storage.tar.gz"
ln -s "$B/storage.tar.gz" "$T/storage.tar.gz"
expect_die "symlinked backup file is refused" "backup is missing storage.tar.gz" tivio_verify_backup "$T" 17

rm -rf "$T"; cp -R "$B" "$T"
rm "$T/database.dump"
expect_die "missing dump is refused" "backup is missing database.dump" tivio_verify_backup "$T" 17
expect_die "missing directory is refused" "backup directory not found" tivio_verify_backup "$WORK/backups/none" 17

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

if ( PATH="$FAKEBIN:$PATH"; tivio_write_output "$WORK/failed-manifest.env" tivio_write_manifest 17 abc unit ) 2>/dev/null; then
    fail "write_output: a manifest step that exits reports success"
else
    pass "write_output: a manifest step that exits fails the write"
fi
if ( tivio_write_output "$WORK/false.out" false ); then fail "write_output: failing command reports success"; else pass "write_output: failing command fails the write"; fi
tivio_write_output "$WORK/good-manifest.env" tivio_write_manifest 17 abc unit &&
    grep -q '^KEY_FINGERPRINT=v1:' "$WORK/good-manifest.env" && pass "write_output: manifest written" || fail "write_output: manifest"
if ( tivio_read_input "$WORK/missing-file" cat ) >/dev/null 2>&1; then fail "read_input: unreadable file reports success"; else pass "read_input: unreadable file fails"; fi

W="$WORK/backups/written"
make_backup "$W" 17
expect_ok "check_written: complete backup" tivio_check_written "$W"
: > "$W/manifest.env"
expect_die "check_written: empty manifest" "manifest.env is empty" tivio_check_written "$W"
printf 'FORMAT_VERSION=2\n' > "$W/manifest.env"
expect_die "check_written: manifest without fingerprint" "has no key fingerprint" tivio_check_written "$W"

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

# --- ./tivio restore stops before its first change ---------------------------

P="$WORK/project"
mkdir -p "$P/scripts/lib" "$P/bin" "$P/backups"
cp "$REPO/tivio" "$REPO/.env.example" "$REPO/versions.env" "$P/"
cp "$REPO"/scripts/lib/*.sh "$P/scripts/lib/"
cp "$REPO/.env.example" "$P/.env"
(cd "$P" && tivio_fill_secrets .env)
# The fake docker: version answers, the migration count from $FAKE_COUNT,
# every call recorded in $FAKE_LOG.
cat > "$P/bin/docker" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$*" in
    "compose version") echo "Docker Compose version v2.30.0" ;;
    "compose version --short") echo "2.30.0" ;;
    "compose config --services") printf 'db\nauth\nrest\nstorage\ntivio\n' ;;
    *"psql -U supabase_admin -d postgres -Atc select count(*) from tivio_migrations.schema_migrations") echo "$FAKE_COUNT" ;;
    *" pg_dump "*) echo "PGDMP fake dump" ;;
    "compose run "*"storage-xattrs.js check"*)
        [ "${FAKE_XATTRS_CHECK:-ok}" = ok ] || { echo "storage-xattrs: line 2 of the Storage metadata of the backup has an invalid path" >&2; exit 1; }
        ;;
    "compose run "*"storage-xattrs.js dump /var/lib/storage")
        printf '{"format":"tivio-storage-xattrs","version":1}\n'
        ;;
    "compose run "*)
        # The Storage archive of create_backup: -v TARGET:/backup:z.
        previous=""
        for argument in "$@"; do
            if [ "$previous" = "-v" ]; then
                case "$argument" in
                    *:/backup:z) echo "fake archive" | gzip > "${argument%:/backup:z}/storage.tar.gz" ;;
                esac
            fi
            previous=$argument
        done
        ;;
    *) exit 0 ;;
esac
EOF
chmod +x "$P/bin/docker"

# A backup of this project (its .env secrets).
SECRETS="$P/.env"
make_backup "$P/backups/tivio-unit" 17

# run_restore NAME PATTERN COUNT ARG...: ./tivio restore fails with PATTERN
# and nothing but read-only docker calls happened; .env is unchanged.
run_restore() {
    run_name=$1
    run_pattern=$2
    FAKE_COUNT=$3
    shift 3
    FAKE_LOG="$WORK/docker.log"
    : > "$FAKE_LOG"
    export FAKE_COUNT FAKE_LOG
    env_before=$(sha256sum < "$P/.env")
    backups_before=$(ls "$P/backups")
    if (cd "$P" && PATH="$P/bin:$PATH" COMPOSE_FILE=compose.yml ./tivio restore "$@") > "$WORK/out" 2> "$WORK/err"; then
        fail "$run_name: restore succeeded"
        return
    fi
    grep -Fq -- "$run_pattern" "$WORK/err" || { fail "$run_name: unexpected message: $(cat "$WORK/err")"; return; }
    unexpected=$(grep -Ev '^compose version( --short)?$|select count\(\*\) from tivio_migrations\.schema_migrations$' "$FAKE_LOG" || true)
    [ -z "$unexpected" ] || { fail "$run_name: changing docker calls: $unexpected"; return; }
    [ "$(sha256sum < "$P/.env")" = "$env_before" ] || { fail "$run_name: .env changed"; return; }
    [ "$(ls "$P/backups")" = "$backups_before" ] || { fail "$run_name: a backup was written"; return; }
    pass "$run_name"
}

run_restore "launcher: no --yes" "restore is destructive" 17 backups/tivio-unit
run_restore "launcher: migration count" "backup has 17 migrations, this database has 18" 18 backups/tivio-unit --yes
cp "$P/.env" "$WORK/env.saved"
envfile_set "$P/.env" ANON_KEY "$(tivio_sign_token "$(envfile_get "$P/.env" JWT_SECRET)" anon 1 2)"
run_restore "launcher: other ANON_KEY" "backup was made with other secrets" 17 backups/tivio-unit --yes
cp "$WORK/env.saved" "$P/.env"
# Without TIVIO_SECRET_KEY the launcher would generate one; the check comes
# first and stops.
envfile_set "$P/.env" TIVIO_SECRET_KEY generate-me
run_restore "launcher: missing TIVIO_SECRET_KEY stops before generating it" "TIVIO_SECRET_KEY is not configured" 17 backups/tivio-unit --yes
cp "$WORK/env.saved" "$P/.env"
mkdir -p "$P/backups/old"
cp "$O"/* "$P/backups/old/"
run_restore "launcher: backup without fingerprint" "backup has no key fingerprint" 17 backups/old --yes
run_restore "launcher: unknown option" "unknown restore option: --force" 17 backups/tivio-unit --yes --force

# The accepted case gets past every check to the first change (stopping
# the services); the fake docker cannot do the rest.
FAKE_LOG="$WORK/docker.log"; FAKE_COUNT=17; export FAKE_LOG FAKE_COUNT
: > "$FAKE_LOG"
(cd "$P" && PATH="$P/bin:$PATH" COMPOSE_FILE=compose.yml ./tivio restore backups/tivio-unit --yes) > "$WORK/out" 2> "$WORK/err" || true
if grep -q "OK  Backup checksums, format, migrations (17) and key fingerprint" "$WORK/out" &&
    grep -q '^compose stop' "$FAKE_LOG"; then
    pass "launcher: matching backup passes the checks"
    grep -q 'storage-xattrs.js check' "$FAKE_LOG" && pass "launcher: the Storage metadata is checked" || fail "launcher: no Storage metadata check"
else
    fail "launcher: matching backup: $(cat "$WORK/err")"
fi

# An invalid storage-xattrs.jsonl (its checksum matches) stops the restore
# before the first change: no stop, no safety backup, no database or Storage
# change, .env unchanged.
: > "$FAKE_LOG"
env_before=$(sha256sum < "$P/.env")
backups_before=$(ls "$P/backups")
if (cd "$P" && FAKE_XATTRS_CHECK=fail PATH="$P/bin:$PATH" COMPOSE_FILE=compose.yml ./tivio restore backups/tivio-unit --yes) > "$WORK/out" 2> "$WORK/err"; then
    fail "launcher: invalid Storage metadata: restore succeeded"
elif ! grep -q 'is invalid; nothing was changed' "$WORK/err"; then
    fail "launcher: invalid Storage metadata: unexpected message: $(cat "$WORK/err")"
elif unexpected=$(grep -Ev '^compose version( --short)?$|select count\(\*\) from tivio_migrations\.schema_migrations$|storage-xattrs\.js check' "$FAKE_LOG"); then
    fail "launcher: invalid Storage metadata: changing docker calls: $unexpected"
elif [ "$(sha256sum < "$P/.env")" != "$env_before" ] || [ "$(ls "$P/backups")" != "$backups_before" ]; then
    fail "launcher: invalid Storage metadata: .env or backups changed"
else
    pass "launcher: invalid Storage metadata stops the restore before any change"
fi


# ./tivio backup with a manifest step that fails: no backup is reported.
: > "$FAKE_LOG"
if (cd "$P" && PATH="$FAKEBIN:$P/bin:$PATH" COMPOSE_FILE=compose.yml ./tivio backup) > "$WORK/out" 2> "$WORK/err"; then
    fail "launcher: backup with a failing manifest step succeeded"
elif grep -q "Backup written" "$WORK/out"; then
    fail "launcher: backup with a failing manifest step reports a backup"
elif grep -q "could not write the backup manifest" "$WORK/err"; then
    pass "launcher: backup with a failing manifest step exits non-zero"
else
    fail "launcher: failing manifest step: unexpected message: $(cat "$WORK/err")"
fi
# The same backup without the failure gets past tivio_check_written (the
# doctor afterwards fails without a stack).
: > "$FAKE_LOG"
(cd "$P" && PATH="$P/bin:$PATH" COMPOSE_FILE=compose.yml ./tivio backup) > "$WORK/out" 2> "$WORK/err" || true
# The restart also removes orphans (Kong/Supavisor of an updated install).
if grep -q '^compose up -d --wait --remove-orphans$' "$FAKE_LOG" && ! grep -q "incomplete\|could not write" "$WORK/err"; then
    pass "launcher: complete backup passes the written check"
else
    fail "launcher: backup: $(cat "$WORK/err")"
fi

if [ "$failures" -ne 0 ]; then
    echo "unit-backup: $failures FAILED" >&2
    exit 1
fi
echo "unit-backup: OK"
