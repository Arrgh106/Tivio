# shellcheck shell=sh
# Shared shell functions: backup and restore.
#
# Sourced by the All-in-One tool (`tivio backup|restore` inside the
# container, aio/rootfs/usr/local/lib/tivio-aio/tool) and the unit tests
# (tests/unit-backup.sh, tests/unit-storage-xattrs.sh). Backups of the
# former Compose variant have the same format and are restored too. Needs
# env.sh, secrets.sh, sha256sum and openssl. Callers define:
#   die MESSAGE                print and exit
#   tivio_psql ARG...          psql against the database (see instance.sh)
#   tivio_pg_tool PROGRAM ARG...
#                              run pg_dump or pg_restore against the
#                              database, stdin/stdout passed through
#   tivio_secret_value KEY     the current value of a deployment secret
#   tivio_backup_read FILE [SIZE]
#                              print a file of a backup to be restored: sh -c
#                              "$TIVIO_BACKUP_READ_FILE" sh FILE SIZE (the
#                              tool runs it as the owner of /config, not as
#                              root)
#   tivio_backup_write FILE    write stdin into FILE of a new backup (the
#                              tool writes as the owner of /config)
#   tivio_storage_run PROGRAM ARG...
#                              run PROGRAM as the owner of the Storage files,
#                              which it sees at $TIVIO_STORAGE_DIR (set by the
#                              caller); stdin and stdout passed through
#   storage_xattrs COMMAND     storage-xattrs.js COMMAND on the Storage files
#                              (stdin and stdout passed through)
#   tivio_check_storage_xattrs STAGE
#                              storage-xattrs.js check of STAGE's
#                              storage-xattrs.jsonl (stdin) against STAGE's
#                              storage.tar.gz (fd 3)
#
# A restore reads every file of the backup exactly once, into a private
# directory of the caller (the stage, see tivio_verify_backup): the checksums
# are verified there, and every later check and the restore itself read only
# that copy, so nothing can change a file between its check and its use.
#
# Backup format 2, one directory tivio-<UTC time>-<6 hex>:
#   database.dump        pg_dump --format=custom --data-only of
#                        TIVIO_BACKUP_SCHEMAS, without the rows of
#                        TIVIO_BACKUP_SKIP_DATA (Root sessions: a restore
#                        signs Root out; the Root account itself is kept)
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
# (tivio_repair_storage in instance.sh), so format-1 backups work too.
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

# The read of one file of a backup, run by sh as the reader (the caller's
# tivio_backup_read): FILE ($1) is opened once, as stdin, and refused unless
# the opened file is FILE itself (not reached through a link; checked
# through /proc/self/fd/0 where there is one) and a regular file. Then
# exactly its size at the open is copied to stdout, and with SIZE ($2, the
# size the caller saw) only when it is that size: a file swapped for a link
# to /dev/zero, or one that keeps growing, cannot fill the stage. A FIFO
# swapped in blocks the open (only the owner's own restore waits; Ctrl-C).
TIVIO_BACKUP_READ_FILE='exec < "$1" || exit 1
read_dir=$(cd -P -- "$(dirname -- "$1")" && pwd -P) || exit 1
if [ -e /proc/self/fd/0 ]; then
    if [ "$(readlink /proc/self/fd/0)" != "$read_dir/$(basename -- "$1")" ] || [ ! -f /proc/self/fd/0 ]; then
        echo "$1 is not a regular file of the backup (a link?)" >&2
        exit 1
    fi
    read_size=$(stat -L -c %s /proc/self/fd/0) || exit 1
else
    if [ -L "$1" ] || [ ! -f "$1" ]; then
        echo "$1 is not a regular file of the backup (a link?)" >&2
        exit 1
    fi
    read_size=$(stat -f %z -- "$1" 2>/dev/null || stat -c %s -- "$1") || exit 1
fi
if [ -n "${2:-}" ] && [ "$read_size" != "$2" ]; then
    echo "$1 changed during the restore" >&2
    exit 1
fi
head -c "$read_size"'

# tivio_file_size FILE: the size of FILE in bytes (GNU, busybox or BSD stat).
tivio_file_size() {
    stat -c %s -- "$1" 2>/dev/null || stat -f %z -- "$1"
}

# tivio_require_space DIR BYTES WHAT: DIR's file system has room for BYTES
# more (plus 16 MiB for listings); dies naming WHAT otherwise.
tivio_require_space() {
    space_free=$(df -Pk "$1" | awk 'NR == 2 { print $4 }')
    case "$space_free" in
        ""|*[!0-9]*) die "cannot read the free space of $1" ;;
    esac
    space_need=$(( ($2 + 1023) / 1024 + 16384 ))
    if [ "$space_free" -lt "$space_need" ]; then
        die "not enough free space for $3 in $1: needs $((space_need / 1024)) MiB, has $((space_free / 1024)) MiB"
    fi
}
TIVIO_BACKUP_XATTRS=storage-xattrs.jsonl
TIVIO_BACKUP_SCHEMAS="public auth storage tivio_private tivio_migrations tivio"
# Tables of those schemas whose rows never go into a backup. The restore
# empties them like every other table (tivio_truncate_sql).
TIVIO_BACKUP_SKIP_DATA="tivio_private.root_sessions"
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

# tivio_upstream_migration_level DB_NAME storage|auth: the newest applied
# migration of Storage (the highest id in storage.migrations) or of GoTrue
# (the highest version in auth.schema_migrations), digits only; empty when
# the table does not exist (yet). Fails when the database cannot be read.
# Only the maximum counts: a newer GoTrue that adds a migration with an
# older timestamp than the current maximum is not detected here; such a
# backup fails inside the data load instead (one transaction, nothing
# changed), as before these levels existed.
tivio_upstream_migration_level() {
    case "$2" in
        storage) level_table=storage.migrations level_column=id ;;
        auth) level_table=auth.schema_migrations level_column=version ;;
        *) die "unknown migration table: $2" ;;
    esac
    level_exists=$(tivio_psql -U supabase_admin -d "$1" -Atc "select to_regclass('$level_table') is not null") || return 1
    [ "$level_exists" = t ] || return 0
    tivio_psql -U supabase_admin -d "$1" -Atc \
        "select coalesce(max($level_column::text::numeric)::text, '') from $level_table where $level_column::text ~ '^[0-9]+\$'"
}

# tivio_level_newer A B: the decimal number A is greater than B (any length:
# GoTrue's versions are 14-digit timestamps).
tivio_level_newer() {
    newer_a=$(printf '%s' "$1" | sed 's/^0*//')
    newer_b=$(printf '%s' "$2" | sed 's/^0*//')
    if [ "${#newer_a}" -ne "${#newer_b}" ]; then
        [ "${#newer_a}" -gt "${#newer_b}" ]
        return
    fi
    [ "$newer_a" != "$newer_b" ] &&
        [ "$(printf '%s\n%s\n' "$newer_a" "$newer_b" | LC_ALL=C sort | tail -n 1)" = "$newer_a" ]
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
        $(for dump_schema in $TIVIO_BACKUP_SCHEMAS; do printf -- '--schema=%s\n' "$dump_schema"; done) \
        $(for skip_table in $TIVIO_BACKUP_SKIP_DATA; do printf -- '--exclude-table-data=%s\n' "$skip_table"; done)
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
    for written_key in STORAGE_MIGRATION_LEVEL AUTH_MIGRATION_LEVEL; do
        case "$(tivio_manifest_value "$written_manifest" "$written_key")" in
            ""|*[!0-9]*) die "backup $1 is incomplete: its manifest has no $written_key" ;;
        esac
    done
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

# tivio_write_manifest MIGRATION_COUNT SOURCE_COMMIT CREATED_BY STORAGE_LEVEL
# AUTH_LEVEL: manifest.env of a new backup, to stdout. FORMAT_VERSION 2
# added storage-xattrs.jsonl (versions that know only format 1 refuse such a
# backup). STORAGE_MIGRATION_LEVEL and AUTH_MIGRATION_LEVEL
# (tivio_upstream_migration_level) came later within format 2: older
# versions ignore them, and backups without them are checked as before.
tivio_write_manifest() {
    for manifest_level in "${4-}" "${5-}"; do
        case "$manifest_level" in
            ""|*[!0-9]*) die "cannot read the Storage and Auth migration levels of the database" ;;
        esac
    done
    # Computed first: a failure inside a printf argument would go unnoticed.
    manifest_fingerprint=$(tivio_key_fingerprint "$(openssl rand -hex 16)") || exit 1
    printf 'FORMAT_VERSION=%s\n' "$TIVIO_BACKUP_FORMAT"
    printf 'CREATED_AT=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf 'GIT_COMMIT=%s\n' "$2"
    printf 'MIGRATION_COUNT=%s\n' "$1"
    printf 'STORAGE_MIGRATION_LEVEL=%s\n' "$4"
    printf 'AUTH_MIGRATION_LEVEL=%s\n' "$5"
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

# tivio_verify_backup DIR CURRENT_MIGRATION_COUNT STAGE [IMAGE_STORAGE_LEVEL
# IMAGE_AUTH_LEVEL]: the backup's files
# copied once into STAGE (an empty directory only the caller can write; each
# file read through tivio_backup_read), then every check of a restore on that
# copy, before anything is changed. The restore then uses only the files in
# STAGE. Dies with the reason when DIR cannot be restored into this
# installation:
#  - files missing, not regular files, or other files in SHA256SUMS;
#  - a checksum that does not match;
#  - another backup format (1 and 2 are restored);
#  - another number of applied migrations (restore only into the same
#    version);
#  - a Storage or GoTrue schema newer than this image can migrate to (the
#    manifest's STORAGE_MIGRATION_LEVEL or AUTH_MIGRATION_LEVEL, the
#    database's level when the backup was made, above IMAGE_*_LEVEL, the
#    newest migration the image ships, recorded at build time): its data
#    would not fit the tables of this image. Compared with the image, not
#    with this database's migration rows: those are data, and after a
#    restore of an older backup that failed after the load they are the
#    older backup's, which must not block restoring the safety backup.
#    Backups without these fields (made before they were recorded) skip
#    this check, as before. An older level is accepted: the
#    dump carries storage.migrations and auth.schema_migrations, so after
#    the restore Storage and GoTrue see their newer migrations as not
#    applied and run them again at the start (both migrate on every start;
#    their migrations are written to be re-runnable, and
#    tests/smoke-backup-restore.sh restores such a backup). Re-running is
#    deliberate rather than keeping this database's rows: a migration that
#    changes data has to see the older data;
#  - another or no key fingerprint (the backup's sessions and stored
#    credentials would be unusable here).
# Sets TIVIO_BACKUP_HAS_XATTRS to yes when the backup carries checked
# Storage attributes (storage-xattrs.jsonl, format 2), otherwise to no.
tivio_verify_backup() {
    verify_dir=$1
    verify_current_count=$2
    verify_stage=$3
    verify_image_storage=${4-}
    verify_image_auth=${5-}

    [ -d "$verify_stage" ] || die "no staging directory for the restore"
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
    # The one read of each file: into the stage, where the checksums (the
    # list just checked) are verified and from where everything is used.
    # Each file's size is read once: the stage must have room for all of
    # them, and each copy is exactly that size (tivio_backup_read refuses a
    # file of another size at its open), so a file grown in between (say a
    # sparse truncate -s 1T) is refused before anything is written.
    verify_files="database.dump storage.tar.gz manifest.env"
    [ "$verify_listed_format" = 1 ] || verify_files="$verify_files $TIVIO_BACKUP_XATTRS"
    verify_total=0
    verify_sizes=""
    for verify_file in $verify_files; do
        verify_size=$(tivio_file_size "$verify_dir/$verify_file") ||
            die "cannot read the size of $verify_dir/$verify_file"
        case "$verify_size" in
            ""|*[!0-9]*) die "cannot read the size of $verify_dir/$verify_file" ;;
        esac
        verify_total=$((verify_total + verify_size))
        verify_sizes="$verify_sizes $verify_size"
    done
    tivio_require_space "$verify_stage" "$verify_total" "a copy of the backup"
    set -- $verify_sizes
    for verify_file in $verify_files; do
        tivio_backup_read "$verify_dir/$verify_file" "$1" > "$verify_stage/$verify_file" ||
            die "cannot read $verify_dir/$verify_file"
        shift
    done
    printf '%s\n' "$verify_sums" > "$verify_stage/SHA256SUMS"
    (cd "$verify_stage" && sha256sum -c SHA256SUMS) ||
        die "backup checksums do not match; the backup is damaged or incomplete"

    verify_manifest=$(head -c 65536 "$verify_stage/manifest.env") ||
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
    verify_levels=""
    for verify_component in Storage Auth; do
        case "$verify_component" in
            Storage) verify_key=STORAGE_MIGRATION_LEVEL verify_image_level=$verify_image_storage ;;
            Auth) verify_key=AUTH_MIGRATION_LEVEL verify_image_level=$verify_image_auth ;;
        esac
        verify_level=$(tivio_manifest_value "$verify_manifest" "$verify_key") || exit 1
        [ -n "$verify_level" ] || continue
        case "$verify_level" in
            *[!0-9]*) die "backup manifest has an invalid $verify_key" ;;
        esac
        case "$verify_image_level" in
            ""|*[!0-9]*) die "cannot read the $verify_component migration level of this image" ;;
        esac
        if tivio_level_newer "$verify_level" "$verify_image_level"; then
            die "backup was made by a newer version: its $verify_component schema is at migration $verify_level, this image migrates up to $verify_image_level. A backup can only be restored into the version that made it (or one with the same Tivio migrations and newer Storage and Auth): use that version, set up a fresh installation, start it, then restore. Nothing was changed."
        fi
        verify_levels="$verify_levels, $verify_component $verify_level"
    done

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
        die "backup was made with other secrets ($verify_key_names) than this installation has. Restored devices would be signed out and stored source credentials unreadable. Set up this installation with the secrets of the backed-up one first (its secrets.env, or the .env of a former Compose installation, as /config/import.env before the first start), then restore."
    fi
    if [ "$verify_format" = 2 ]; then
        TIVIO_BACKUP_HAS_XATTRS=yes
    else
        TIVIO_BACKUP_HAS_XATTRS=no
    fi
    echo "OK  Backup checksums, format, migrations ($verify_count$verify_levels) and key fingerprint"
}

# tivio_storage_listing_problem LISTING NAMES (required, not redundant beside
# storage-xattrs.js archive: this is the extracting tar's own reading of the
# archive, the JS reader only mirrors it): what the Storage archive holds
# besides regular files and directories below its root, judged from tar's own
# view of it (LISTING: `tar -tvzf`, NAMES: `tar -tzf`, busybox or GNU tar);
# prints nothing when there is nothing. Fails closed: a name with a line
# break continues on the next line, so a line is an entry line only when it
# starts with a mode string (which tar builds from the mode bits, so every
# real entry line has one); only those carry a type, and any line with
# " -> " (a link, busybox shows hard links so too) or a path component ..
# or a leading / is a problem, whichever entry it belongs to.
tivio_storage_listing_problem() {
    awk '
        /^[^ ][-r][-w][-xsS][-r][-w][-xsS][-r][-w][-xtT] / {
            entries++
            type = substr($0, 1, 1)
            if (type != "-" && type != "d") { print "type"; exit }
        }
        NR == 1 && entries == 0 { print "listing"; exit }
        / -> / { print "link"; exit }
    ' "$1"
    awk '
        /^\// || $0 == ".." || /^\.\.\// || /\/\.\.\// || /\/\.\.$/ { print "path"; exit }
    ' "$2"
}

# tivio_check_storage_archive STAGE: the Storage archive of a staged backup
# holds only regular files and directories below its root (no links,
# devices, FIFOs, absolute paths or ..), before anything is extracted:
# tar's own listings (as the owner of the Storage files, every tar error
# fails the check) and storage-xattrs.js, which reads the tar headers itself
# (exact names, also with line breaks). With TIVIO_BACKUP_HAS_XATTRS=yes the
# attributes file must also be valid and name only regular files of the
# archive. Dies otherwise; changes nothing.
tivio_check_storage_archive() {
    archive_stage=$1
    tivio_storage_run tar -tvzf - < "$archive_stage/storage.tar.gz" > "$archive_stage/storage.listing" ||
        die "the Storage archive of the backup cannot be read"
    tivio_storage_run tar -tzf - < "$archive_stage/storage.tar.gz" > "$archive_stage/storage.names" ||
        die "the Storage archive of the backup cannot be read"
    archive_problem=$(tivio_storage_listing_problem "$archive_stage/storage.listing" "$archive_stage/storage.names" | head -n 1)
    rm -f "$archive_stage/storage.listing" "$archive_stage/storage.names"
    [ -z "$archive_problem" ] ||
        die "the Storage archive of the backup holds something other than plain files and directories ($archive_problem); refusing to restore it"
    # busybox tar lists (and extracts) an absolute name without its leading
    # /; storage-xattrs.js sees the name as stored.
    storage_xattrs archive < "$archive_stage/storage.tar.gz" ||
        die "the Storage archive of the backup holds something other than plain files and directories, or is damaged; refusing to restore it"
    if [ "$TIVIO_BACKUP_HAS_XATTRS" = yes ]; then
        tivio_check_storage_xattrs "$archive_stage" ||
            die "the Storage metadata of the backup ($TIVIO_BACKUP_XATTRS) is invalid; nothing was changed"
    fi
}

# The extraction, run by sh as the owner of the Storage files with the
# archive on stdin and the Storage directory as $1: empty it, extract (owners
# not taken from the archive), no set-id bits anywhere and every directory
# readable and enterable by the owner (chmod -R does not follow links), then
# nothing but files and directories may be there (checked before, verified
# here: exit 3, after emptying the directory again, so no link stays there
# for a Storage started before the safety backup is restored); the root
# directory gets mode 0750.
TIVIO_STORAGE_EXTRACT='set -eu
find "$1" -mindepth 1 -delete
tar -xozf - -C "$1"
chmod -R u+rwX,ug-s "$1"
leftover=$(find "$1" ! -type f ! -type d -print)
if [ -n "$leftover" ]; then
    find "$1" -mindepth 1 -delete || true
    echo "the restored Storage files contain links or special files; the Storage directory was emptied" >&2
    exit 3
fi
chmod 0750 "$1"'

# tivio_extract_storage_archive STAGE: replace the Storage files with the
# staged (checked) archive. Fails when any step fails.
tivio_extract_storage_archive() {
    tivio_storage_run sh -c "$TIVIO_STORAGE_EXTRACT" sh "$TIVIO_STORAGE_DIR" < "$1/storage.tar.gz"
}
