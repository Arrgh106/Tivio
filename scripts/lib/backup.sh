# shellcheck shell=sh
# Shared shell functions: backup and restore.
#
# Sourced by ./tivio and the All-in-One tool (aio/: `tivio backup|restore`
# inside the container), so that both write and check the same backup
# format and a backup moves between the two variants. Needs env.sh,
# secrets.sh, sha256sum and openssl. Callers define:
#   die MESSAGE                print and exit
#   tivio_psql ARG...          psql against the database (see instance.sh)
#   tivio_pg_tool PROGRAM ARG...
#                              run pg_dump or pg_restore against the
#                              database, stdin/stdout passed through
#   tivio_secret_value KEY     the current value of a deployment secret
#   tivio_backup_read FILE     print a file of a backup to be restored (the
#                              All-in-One tool reads it as the owner of
#                              /config, not as root)
#   tivio_backup_write FILE    write stdin into FILE of a new backup (the
#                              All-in-One tool writes as the owner of /config)
#   tivio_backup_sums DIR      run `sha256sum -c SHA256SUMS` in DIR (same
#                              identity as tivio_backup_read)
#
# Backup format 2, one directory tivio-<UTC time>-<6 hex>:
#   database.dump        pg_dump --format=custom --data-only of
#                        TIVIO_BACKUP_SCHEMAS
#   storage.tar.gz       the files of the Storage API (file backend)
#   storage-xattrs.jsonl the user.* extended attributes of those files
#                        (storage-xattrs.js dump): Storage keeps each
#                        object's Content-Type and Cache-Control there, and
#                        the busybox tar of the Storage images drops them
#   manifest.env         KEY=value lines, see tivio_write_manifest
#   SHA256SUMS           sha256sum of the other files
#
# Format 1 is the same without storage-xattrs.jsonl; it is still restored.
# After every restore, storage-xattrs.js repair sets the Content-Type and
# Cache-Control attributes that a file still lacks from storage.objects
# (tivio_storage_objects), so restores of format-1 backups work too.
#
# The key fingerprint (KEY_FINGERPRINT) ties a backup to the secrets that
# decide whether its data stays usable: JWT_SECRET (sessions of signed-in
# devices), ANON_KEY (the publishable key the apps keep and the gateway
# compares literally) and TIVIO_SECRET_KEY (stored source credentials and
# Tivio's session cookies). It is an HMAC-SHA256 keyed with a random salt
# that is stored next to it: it shows whether two installations have the
# same secrets without revealing them, and it differs between backups of
# the same installation. A backup without one is refused. It is a
# compatibility check, not an authentication: anyone with a backup can copy
# its manifest next to other data, so only restore backups you trust (a
# restore runs as the database superuser).
#
# The pgsodium root key is not part of it: the backup holds no data
# encrypted with it (no Tivio migration uses pgsodium or Vault, and the
# vault schema is not in TIVIO_BACKUP_SCHEMAS), so each installation keeps
# its own (tests/unit-backup.sh checks the migrations for it).

TIVIO_BACKUP_FORMAT=2
TIVIO_BACKUP_XATTRS=storage-xattrs.jsonl
TIVIO_BACKUP_SCHEMAS="public auth storage tivio_private tivio_migrations tivio"
TIVIO_FINGERPRINT_KEYS="JWT_SECRET ANON_KEY TIVIO_SECRET_KEY"
TIVIO_FINGERPRINT_VERSION=v1

# tivio_backup_id: the name of a new backup directory.
tivio_backup_id() {
    printf 'tivio-%s-%s\n' "$(date -u +%Y%m%dT%H%M%SZ)" "$(openssl rand -hex 3)"
}

# tivio_migration_count DB_NAME: applied Tivio migrations.
tivio_migration_count() {
    tivio_psql -U supabase_admin -d "$1" -Atc "select count(*) from tivio_migrations.schema_migrations"
}

# tivio_dump_database DB_NAME: the database part of a backup, to stdout.
tivio_dump_database() {
    # shellcheck disable=SC2046
    tivio_pg_tool pg_dump \
        -U supabase_admin \
        -d "$1" \
        --format=custom \
        --data-only \
        --no-owner \
        --no-privileges \
        $(for dump_schema in $TIVIO_BACKUP_SCHEMAS; do printf -- '--schema=%s\n' "$dump_schema"; done)
}

# tivio_storage_objects DB_NAME: every Storage object as one JSON line
# {bucket, name, version, mimetype, cacheControl}, the input of
# storage-xattrs.js repair.
tivio_storage_objects() {
    tivio_psql -U supabase_admin -d "$1" -v ON_ERROR_STOP=1 -Atc "select json_build_object('bucket', bucket_id, 'name', name, 'version', version, 'mimetype', metadata->>'mimetype', 'cacheControl', metadata->>'cacheControl') from storage.objects"
}

# tivio_truncate_sql: SQL that empties every table of the backed-up schemas.
tivio_truncate_sql() {
    cat <<'SQL'
DO $$
DECLARE
    table_list text;
BEGIN
    SELECT string_agg(format('%I.%I', schemaname, tablename), ', ')
    INTO table_list
    FROM pg_tables
    WHERE schemaname IN ('public', 'auth', 'storage', 'tivio_private', 'tivio_migrations', 'tivio');

    IF table_list IS NOT NULL THEN
        EXECUTE 'TRUNCATE TABLE ' || table_list || ' RESTART IDENTITY CASCADE';
    END IF;
END
$$;
SQL
}

# tivio_replace_database DB_NAME: replace the data of the backed-up schemas
# with database.dump from stdin, in one transaction. pg_restore turns the
# dump into SQL (no connection of its own); psql runs it after the TRUNCATE.
# COMMIT is sent only when pg_restore read the whole dump, so a damaged
# dump or any SQL error leaves the database as it was.
tivio_replace_database() {
    replace_status=$(mktemp "${TMPDIR:-/tmp}/tivio-restore.XXXXXX")
    if ! {
        printf 'BEGIN;\n'
        tivio_truncate_sql
        if ( tivio_pg_tool pg_restore \
            --data-only \
            --disable-triggers \
            --no-owner \
            --no-privileges \
            --exit-on-error \
            -f - ); then
            printf 'COMMIT;\n'
        else
            echo failed > "$replace_status"
        fi
    } | tivio_psql -q -v ON_ERROR_STOP=1 -U supabase_admin -d "$1" >/dev/null; then
        rm -f "$replace_status"
        return 1
    fi
    if [ -s "$replace_status" ]; then
        rm -f "$replace_status"
        return 1
    fi
    rm -f "$replace_status"
}

# tivio_write_output FILE COMMAND...: COMMAND's output into FILE through the
# caller's tivio_backup_write FILE (stdin to FILE). Fails when COMMAND fails,
# also through exit (it runs in its own subshell), or the writing fails.
tivio_write_output() {
    output_file=$1
    shift
    output_status=$(mktemp "${TMPDIR:-/tmp}/tivio-write.XXXXXX")
    if ! { ( "$@" ) || echo failed > "$output_status"; } | tivio_backup_write "$output_file"; then
        rm -f "$output_status"
        return 1
    fi
    if [ -s "$output_status" ]; then
        rm -f "$output_status"
        return 1
    fi
    rm -f "$output_status"
}

# tivio_read_input FILE COMMAND...: FILE (through tivio_backup_read) as the
# input of COMMAND. Fails when either side fails.
tivio_read_input() {
    input_file=$1
    shift
    input_status=$(mktemp "${TMPDIR:-/tmp}/tivio-read.XXXXXX")
    if ! { ( tivio_backup_read "$input_file" ) || echo failed > "$input_status"; } | ( "$@" ); then
        rm -f "$input_status"
        return 1
    fi
    if [ -s "$input_status" ]; then
        rm -f "$input_status"
        return 1
    fi
    rm -f "$input_status"
}

# tivio_check_written DIR: a backup just written is complete: non-empty
# files and a manifest with format and key fingerprint. Dies otherwise.
tivio_check_written() {
    for written_file in database.dump storage.tar.gz "$TIVIO_BACKUP_XATTRS" manifest.env SHA256SUMS; do
        written_size=$(tivio_backup_read "$1/$written_file" | wc -c | tr -d ' ')
        [ "${written_size:-0}" -gt 0 ] || die "backup $1 is incomplete: $written_file is empty"
    done
    written_manifest=$(tivio_backup_read "$1/manifest.env" | head -c 65536)
    [ "$(tivio_manifest_value "$written_manifest" FORMAT_VERSION)" = "$TIVIO_BACKUP_FORMAT" ] ||
        die "backup $1 is incomplete: its manifest has no format version"
    case "$(tivio_manifest_value "$written_manifest" KEY_FINGERPRINT)" in
        "$TIVIO_FINGERPRINT_VERSION":*:*) ;;
        *) die "backup $1 is incomplete: its manifest has no key fingerprint" ;;
    esac
}

# tivio_key_fingerprint SALT: the fingerprint of the current secrets with
# this salt (32 hex characters), as v1:SALT:HMAC. The secrets reach openssl
# through stdin only (printf is a builtin); the salt is not secret.
tivio_key_fingerprint() {
    fingerprint_salt=$1
    case "$fingerprint_salt" in
        ""|*[!0-9a-f]*) die "invalid key fingerprint salt" ;;
    esac
    [ "${#fingerprint_salt}" -eq 32 ] || die "invalid key fingerprint salt"
    for fingerprint_key in $TIVIO_FINGERPRINT_KEYS; do
        if tivio_secret_missing "$(tivio_secret_value "$fingerprint_key")"; then
            die "$fingerprint_key is not configured"
        fi
    done
    fingerprint_hmac=$(
        for fingerprint_key in $TIVIO_FINGERPRINT_KEYS; do
            printf '%s=%s\n' "$fingerprint_key" "$(tivio_secret_value "$fingerprint_key")"
        done | openssl dgst -sha256 -hmac "$fingerprint_salt" | awk '{ print $NF }'
    )
    case "$fingerprint_hmac" in
        *[!0-9a-f]*|"") die "could not compute the key fingerprint" ;;
    esac
    [ "${#fingerprint_hmac}" -eq 64 ] || die "could not compute the key fingerprint"
    printf '%s:%s:%s\n' "$TIVIO_FINGERPRINT_VERSION" "$fingerprint_salt" "$fingerprint_hmac"
}

# tivio_write_manifest MIGRATION_COUNT SOURCE_COMMIT CREATED_BY: manifest.env
# of a new backup, to stdout. FORMAT_VERSION 2 added storage-xattrs.jsonl
# (launchers that know only format 1 refuse such a backup).
tivio_write_manifest() {
    # Computed first: a failure inside a printf argument would go unnoticed.
    manifest_fingerprint=$(tivio_key_fingerprint "$(openssl rand -hex 16)") || exit 1
    printf 'FORMAT_VERSION=%s\n' "$TIVIO_BACKUP_FORMAT"
    printf 'CREATED_AT=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf 'GIT_COMMIT=%s\n' "$2"
    printf 'MIGRATION_COUNT=%s\n' "$1"
    printf 'CREATED_BY=%s\n' "$3"
    printf 'KEY_FINGERPRINT_KEYS=%s\n' "$(printf '%s' "$TIVIO_FINGERPRINT_KEYS" | tr ' ' ',')"
    printf 'KEY_FINGERPRINT=%s\n' "$manifest_fingerprint"
}

# tivio_manifest_value MANIFEST_TEXT KEY: the value of KEY, empty when it is
# missing. A key that appears twice makes the manifest invalid.
tivio_manifest_value() {
    manifest_matches=$(printf '%s\n' "$1" | grep -c "^$2=" || true)
    case "$manifest_matches" in
        0) return 0 ;;
        1) printf '%s\n' "$1" | grep "^$2=" | cut -d= -f2- ;;
        *) die "backup manifest lists $2 more than once" ;;
    esac
}

# tivio_verify_backup DIR CURRENT_MIGRATION_COUNT: every check of a restore,
# before anything is changed. Dies with the reason when DIR cannot be
# restored into this installation:
#  - files missing, not regular files, or other files in SHA256SUMS;
#  - a checksum that does not match;
#  - another backup format (1 and 2 are restored);
#  - another number of applied migrations (restore only into the same
#    version);
#  - another or no key fingerprint (the backup's sessions and stored
#    credentials would be unusable here).
# Sets TIVIO_BACKUP_HAS_XATTRS to yes when the backup carries checked
# Storage attributes (storage-xattrs.jsonl, format 2), otherwise to no.
tivio_verify_backup() {
    verify_dir=$1
    verify_current_count=$2

    [ -d "$verify_dir" ] || die "backup directory not found: $verify_dir"
    for verify_file in database.dump storage.tar.gz manifest.env SHA256SUMS; do
        if [ -L "$verify_dir/$verify_file" ] || [ ! -f "$verify_dir/$verify_file" ]; then
            die "backup is missing $verify_file (or it is not a regular file)"
        fi
    done

    verify_sums=$(tivio_backup_read "$verify_dir/SHA256SUMS" | head -c 65536) ||
        die "cannot read $verify_dir/SHA256SUMS"
    verify_listed=$(printf '%s\n' "$verify_sums" | awk '
        NF == 0 { next }
        NF != 2 || $1 !~ /^[0-9a-f]+$/ || length($1) != 64 { print "invalid"; next }
        { name = $2; sub(/^\*/, "", name); print name }
    ' | sort | tr '\n' ' ')
    case "$verify_listed" in
        "database.dump manifest.env storage.tar.gz ") verify_listed_format=1 ;;
        "database.dump manifest.env $TIVIO_BACKUP_XATTRS storage.tar.gz ") verify_listed_format=2 ;;
        *) die "backup SHA256SUMS must list exactly database.dump, storage.tar.gz, manifest.env and (from format 2) $TIVIO_BACKUP_XATTRS" ;;
    esac
    if [ "$verify_listed_format" = 2 ]; then
        if [ -L "$verify_dir/$TIVIO_BACKUP_XATTRS" ] || [ ! -f "$verify_dir/$TIVIO_BACKUP_XATTRS" ]; then
            die "backup is missing $TIVIO_BACKUP_XATTRS (or it is not a regular file)"
        fi
    fi
    tivio_backup_sums "$verify_dir" || die "backup checksums do not match; the backup is damaged or incomplete"

    verify_manifest=$(tivio_backup_read "$verify_dir/manifest.env" | head -c 65536) ||
        die "cannot read $verify_dir/manifest.env"
    verify_format=$(tivio_manifest_value "$verify_manifest" FORMAT_VERSION) || exit 1
    case "$verify_format" in
        1|2) ;;
        *) die "unsupported backup format: ${verify_format:-unknown}" ;;
    esac
    [ "$verify_format" = "$verify_listed_format" ] ||
        die "backup format $verify_format does not match its files (SHA256SUMS lists those of format $verify_listed_format)"

    verify_count=$(tivio_manifest_value "$verify_manifest" MIGRATION_COUNT) || exit 1
    case "$verify_count" in
        ""|*[!0-9]*) die "backup manifest has an invalid migration count" ;;
    esac
    case "$verify_current_count" in
        ""|*[!0-9]*) die "cannot read the migration count of this database" ;;
    esac
    if [ "$verify_count" -ne "$verify_current_count" ]; then
        die "backup has $verify_count migrations, this database has $verify_current_count. A backup can only be restored into the same version: use the version that matches the backup, set up a fresh installation, start it, then restore."
    fi

    verify_fingerprint=$(tivio_manifest_value "$verify_manifest" KEY_FINGERPRINT) || exit 1
    verify_keys=$(tivio_manifest_value "$verify_manifest" KEY_FINGERPRINT_KEYS) || exit 1
    verify_key_names=$(printf '%s' "$TIVIO_FINGERPRINT_KEYS" | tr ' ' ',')
    if [ -z "$verify_fingerprint" ] && [ -z "$verify_keys" ]; then
        die "backup has no key fingerprint, so it cannot be checked against this installation's secrets ($verify_key_names); make a new backup with this version"
    fi
    [ "$verify_keys" = "$verify_key_names" ] ||
        die "backup key fingerprint covers ${verify_keys:-nothing}, expected $verify_key_names; it was made by another version"
    case "$verify_fingerprint" in
        "$TIVIO_FINGERPRINT_VERSION":*:*) ;;
        *) die "backup has an invalid key fingerprint" ;;
    esac
    verify_salt=${verify_fingerprint#*:}
    verify_salt=${verify_salt%%:*}
    case "$verify_salt" in
        ""|*[!0-9a-f]*) die "backup has an invalid key fingerprint" ;;
    esac
    [ "${#verify_salt}" -eq 32 ] || die "backup has an invalid key fingerprint"
    verify_expected=$(tivio_key_fingerprint "$verify_salt") || exit 1
    if [ "$verify_expected" != "$verify_fingerprint" ]; then
        die "backup was made with other secrets ($verify_key_names) than this installation has. Restored devices would be signed out and stored source credentials unreadable. Set up this installation with the secrets of the backed-up one first (Compose: its .env; All-in-One: /config/import.env before the first start), then restore."
    fi
    if [ "$verify_format" = 2 ]; then
        TIVIO_BACKUP_HAS_XATTRS=yes
    else
        TIVIO_BACKUP_HAS_XATTRS=no
    fi
    echo "OK  Backup checksums, format, migrations ($verify_count) and key fingerprint"
}
