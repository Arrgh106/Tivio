# shellcheck shell=sh
# Shared shell functions: proxy settings, migrations, instance settings,
# avatar assets, the service checks and the sign-up warning.
#
# Sourced by the All-in-One scripts (common.sh). Callers define:
#   die MESSAGE        print and exit
#   tivio_psql ARG...  run psql against the Tivio database with these
#                      arguments, stdin passed through (common.sh: the local
#                      socket of the database)

# tivio_proxy_hops MODE: reverse proxies in front of Tivio (its rate limits
# take the client IP from X-Forwarded-For): Caddy alone (bundled), or an
# external proxy plus Caddy (external).
tivio_proxy_hops() {
    if [ "$1" = "external" ]; then
        printf '2\n'
    else
        printf '1\n'
    fi
}

# tivio_public_url_settings URL: the settings that follow from the public
# URL, as KEY=value lines (URL without a trailing slash, no spaces).
tivio_public_url_settings() {
    public_settings_url=${1%/}
    public_settings_hostport=${public_settings_url#*://}
    public_settings_hostport=${public_settings_hostport%%/*}
    public_settings_host=${public_settings_hostport%:*}
    printf '%s\n' \
        "SUPABASE_PUBLIC_URL=$public_settings_url" \
        "API_EXTERNAL_URL=$public_settings_url" \
        "SITE_URL=$public_settings_url" \
        "ADDITIONAL_REDIRECT_URLS=$public_settings_url" \
        "MAILER_EXTERNAL_HOSTS=$public_settings_hostport" \
        "WEBAUTHN_RP_ID=$public_settings_host" \
        "WEBAUTHN_RP_ORIGINS=$public_settings_url"
}

# tivio_derive_public_settings MODE DOMAIN PUBLIC_URL: check the proxy mode
# and public address of the user's settings (init) and set
# TIVIO_DERIVED_MODE, TIVIO_DERIVED_DOMAIN, TIVIO_DERIVED_URL and
# TIVIO_DERIVED_CADDY_ADDRESS; dies on invalid input. Tested by
# tests/unit-aio-settings.sh.
#   external (default, empty MODE): behind a reverse proxy (NPM, SWAG,
#     Traefik), one HTTP port (container port 80); the public URL is
#     https://DOMAIN or PUBLIC_URL.
#   bundled: HTTPS through Caddy on ports 80/443 with a certificate for
#     DOMAIN (ACME).
tivio_derive_public_settings() {
    derive_mode=$1
    derive_domain=$2
    derive_url=$3
    [ -n "$derive_mode" ] || derive_mode=external
    validate_proxy_mode "$derive_mode"
    if [ -n "$derive_domain" ]; then
        derive_domain=$(normalize_domain "$derive_domain") || exit 1
    fi
    if [ -n "$derive_url" ]; then
        validate_http_url "$derive_url" "TIVIO_PUBLIC_URL"
        derive_url=${derive_url%/}
        case "${derive_url#*://}" in
            */*|*[!A-Za-z0-9.:-]*|"") die "TIVIO_PUBLIC_URL must be scheme://host[:port] without a path" ;;
        esac
    fi
    if [ "$derive_mode" = "bundled" ]; then
        [ -n "$derive_domain" ] || die "TIVIO_PROXY_MODE=bundled needs TIVIO_DOMAIN (the host name of the certificate)"
        if [ -n "$derive_url" ] && [ "$derive_url" != "https://$derive_domain" ]; then
            die "with TIVIO_PROXY_MODE=bundled the public URL is https://$derive_domain; remove TIVIO_PUBLIC_URL"
        fi
        derive_url="https://$derive_domain"
        TIVIO_DERIVED_CADDY_ADDRESS=$derive_domain
    else
        if [ -z "$derive_url" ]; then
            [ -n "$derive_domain" ] || die "set TIVIO_DOMAIN (host name of the reverse proxy) or TIVIO_PUBLIC_URL"
            derive_url="https://$derive_domain"
        fi
        TIVIO_DERIVED_CADDY_ADDRESS=:80
    fi
    if [ -z "$derive_domain" ]; then
        derive_domain=${derive_url#*://}
        derive_domain=${derive_domain%:*}
    fi
    TIVIO_DERIVED_MODE=$derive_mode
    TIVIO_DERIVED_DOMAIN=$derive_domain
    TIVIO_DERIVED_URL=$derive_url
}

# tivio_derived_settings: the settings that follow from the last
# tivio_derive_public_settings, as KEY=value lines.
tivio_derived_settings() {
    printf 'TIVIO_PROXY_MODE=%s\n' "$TIVIO_DERIVED_MODE"
    printf 'TIVIO_PROXY_HOPS=%s\n' "$(tivio_proxy_hops "$TIVIO_DERIVED_MODE")"
    printf 'TIVIO_DOMAIN=%s\n' "$TIVIO_DERIVED_DOMAIN"
    tivio_public_url_settings "$TIVIO_DERIVED_URL"
}

# tivio_migrate MIGRATIONS_DIR DB_NAME: apply the migrations that are not
# recorded in tivio_migrations.schema_migrations yet, then update the
# extensions (tivio_update_extensions).
tivio_migrate() {
    migrations_dir=$1
    db_name=$2

    for migration in "$migrations_dir"/*.sql; do
        name=$(basename "$migration")
        version=${name%%_*}
        table_exists=$(tivio_psql -U supabase_admin -d "$db_name" -Atc "select to_regclass('tivio_migrations.schema_migrations') is not null" 2>/dev/null || true)
        applied="f"
        if [ "$table_exists" = "t" ]; then
            applied=$(tivio_psql -U supabase_admin -d "$db_name" -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '$version')" 2>/dev/null || true)
        fi

        if [ "$applied" = "t" ]; then
            continue
        fi

        echo "Applying $name"
        tivio_psql -v ON_ERROR_STOP=1 -U supabase_admin -d "$db_name" < "$migration"
    done

    tivio_update_extensions "$db_name"
}

# tivio_update_extensions DB_NAME: bring every installed extension to the
# version of the running image. A new supabase/postgres image only replaces
# the libraries; the SQL objects keep the version of the image that created
# them until ALTER EXTENSION ... UPDATE. pg_graphql ships no update scripts
# (and no files of older versions), so it is dropped and created again: it
# holds no data, and the event triggers of the Supabase initialisation
# recreate graphql_public.graphql. Each extension in its own subtransaction:
# one that cannot be updated is reported as a WARNING and left as it is, it
# never stops the start (nor does a failure of this whole step). Without an
# outdated extension it changes nothing.
tivio_update_extensions() {
    tivio_psql -v ON_ERROR_STOP=1 -U supabase_admin -d "$1" -Atq <<'SQL' ||
DO $$
DECLARE
    ext record;
BEGIN
    FOR ext IN
        SELECT e.extname, e.extversion, a.default_version
        FROM pg_extension AS e
        JOIN pg_available_extensions AS a ON a.name = e.extname
        WHERE a.default_version IS NOT NULL
          AND e.extversion IS DISTINCT FROM a.default_version
        ORDER BY e.extname
    LOOP
        BEGIN
            IF EXISTS (
                SELECT 1
                FROM pg_extension_update_paths(ext.extname) AS p
                WHERE p.source = ext.extversion
                  AND p.target = ext.default_version
                  AND p.path IS NOT NULL
            ) THEN
                EXECUTE format('ALTER EXTENSION %I UPDATE', ext.extname);
            ELSIF ext.extname = 'pg_graphql' THEN
                DROP EXTENSION pg_graphql;
                CREATE EXTENSION pg_graphql;
            ELSE
                RAISE WARNING 'extension % %: no update path to %, left as it is',
                    ext.extname, ext.extversion, ext.default_version;
                CONTINUE;
            END IF;
            RAISE NOTICE 'extension % updated from % to %',
                ext.extname, ext.extversion, ext.default_version;
        EXCEPTION WHEN OTHERS THEN
            RAISE WARNING 'extension % %: update to % failed: %',
                ext.extname, ext.extversion, ext.default_version, SQLERRM;
        END;
    END LOOP;
END
$$;
SQL
        echo "tivio-aio: warning: the extension update did not run; the extensions keep their versions" >&2
}

# tivio_outdated_extensions DB_NAME: the installed extensions that are not at
# the version of this image (the same selection as tivio_update_extensions),
# one "name installed (image default)" per line; empty when every extension
# is current. Fails when the database cannot be read.
tivio_outdated_extensions() {
    tivio_psql -v ON_ERROR_STOP=1 -U supabase_admin -d "$1" -Atq <<'SQL'
SELECT e.extname || ' ' || e.extversion || ' (image ' || a.default_version || ')'
FROM pg_extension AS e
JOIN pg_available_extensions AS a ON a.name = e.extname
WHERE a.default_version IS NOT NULL
  AND e.extversion IS DISTINCT FROM a.default_version
ORDER BY e.extname;
SQL
}

# tivio_check_extensions DB_NAME RESTART_COMMAND [warn]: every extension at
# the version of this image. Each start updates them
# (tivio_update_extensions); one that is not at that version (no update
# path, a failed update) is named, with the restart that tries again and
# where its warning is. That fails the check; with "warn" it is a WARN line
# only (backup and restore: their work does not depend on it).
tivio_check_extensions() {
    check_outdated=$(tivio_outdated_extensions "$1") ||
        die "cannot read the extension versions of the database"
    if [ -z "$check_outdated" ]; then
        echo "OK  Database extensions (at the versions of this image)"
        return 0
    fi
    check_outdated=$(printf '%s\n' "$check_outdated" | awk 'NR > 1 { printf ", " } { printf "%s", $0 }')
    check_message="database extensions not at the version of this image: $check_outdated. Every start updates them: restart the container ($2); if one stays as it is, its warning (\"extension ...\") is in docker logs"
    if [ "${3-}" = warn ]; then
        echo "WARN $check_message" >&2
        return 0
    fi
    die "$check_message"
}

# tivio_configure_instance DB_NAME CATALOG_URL TIVIO_DB_PASSWORD: store the
# default catalog URL and set the tivio_app role's password.
tivio_configure_instance() {
    db_name=$1
    catalog_url=$2
    tivio_db_password=$3

    tivio_psql \
        -v ON_ERROR_STOP=1 \
        -v "catalog_url=$catalog_url" \
        -U supabase_admin \
        -d "$db_name" <<'SQL'
INSERT INTO tivio_private.instance_settings (key, value, updated_at)
VALUES ('default_catalog_url', :'catalog_url', now())
ON CONFLICT (key) DO UPDATE
SET value = excluded.value,
    updated_at = excluded.updated_at;
SQL

    # Migration 12 creates the role without a password; Tivio logs in with
    # TIVIO_DB_PASSWORD.
    tivio_set_role_password "$db_name" tivio_app TIVIO_DB_PASSWORD "$tivio_db_password"
}

# The database roles of the services and the secret that holds each one's
# password (secrets.env). Each service logs in with its own role and
# password; supabase_admin and postgres keep POSTGRES_PASSWORD, which no
# service but the database gets. The Supabase initialisation gives these
# roles POSTGRES_PASSWORD (aio/db/roles.sql); tivio_set_service_passwords
# replaces it on every start, before the services start.
TIVIO_SERVICE_ROLES="supabase_auth_admin:AUTH_DB_PASSWORD authenticator:REST_DB_PASSWORD supabase_storage_admin:STORAGE_DB_PASSWORD"

# Login roles of the Supabase initialisation that no service here uses: the
# initialisation gives them POSTGRES_PASSWORD (aio/db/roles.sql);
# tivio_set_service_passwords removes it (PASSWORD NULL: no password
# sign-in at all; what they own and their grants stay).
TIVIO_UNUSED_ROLES="pgbouncer supabase_functions_admin"

# tivio_set_service_passwords DB_NAME: set the password of every role of
# TIVIO_SERVICE_ROLES from its secret (the variable of that name, from
# runtime.env) and remove the password of TIVIO_UNUSED_ROLES (those that
# exist). Idempotent; dies when a secret is missing.
tivio_set_service_passwords() {
    for service_role in $TIVIO_SERVICE_ROLES; do
        service_role_secret=${service_role#*:}
        service_role_value=$(eval "printf '%s' \"\${$service_role_secret-}\"")
        tivio_secret_missing "$service_role_value" && die "$service_role_secret is not configured"
        tivio_set_role_password "$1" "${service_role%%:*}" "$service_role_secret" "$service_role_value"
    done
    for unused_role in $TIVIO_UNUSED_ROLES; do
        tivio_psql -q -v ON_ERROR_STOP=1 -v "role=$unused_role" -U supabase_admin -d "$1" <<'SQL'
SELECT format('ALTER ROLE %I WITH PASSWORD NULL', rolname)
FROM pg_roles
WHERE rolname = :'role'
\gexec
SQL
    done
}

# tivio_rollback_service_passwords DB_NAME ADMIN_PASSWORD: give the roles of
# TIVIO_SERVICE_ROLES the administrators' password again, the one images
# before their own passwords connect with (tool: prepare-rollback). The next
# start of this image gives them their own ones again.
tivio_rollback_service_passwords() {
    for service_role in $TIVIO_SERVICE_ROLES; do
        tivio_set_role_password "$1" "${service_role%%:*}" POSTGRES_PASSWORD "$2"
    done
}

# tivio_set_role_password DB_NAME ROLE SECRET_NAME PASSWORD: set ROLE's
# password (SECRET_NAME only names it in errors). The password goes through
# stdin (printf is a shell builtin, so it never appears in a process list),
# is quoted by psql, and the session keeps the statement out of the server
# log, pgaudit and pg_stat_statements (which would otherwise store it in
# plain text). log_min_error_statement = panic also keeps a failing ALTER
# ROLE from being logged with its statement (supabase_admin is a superuser).
tivio_set_role_password() {
    case "$2" in
        ""|*[!a-z_]*) die "invalid role name: $2" ;;
    esac
    case "$4" in
        ""|*[!0-9A-Za-z]*) die "$3 may only contain letters and digits" ;;
    esac
    {
        printf '%s\n' "SET log_statement = 'none';" \
            "SET pgaudit.log = 'none';" \
            "SET pg_stat_statements.track_utility = off;" \
            "SET log_min_error_statement = panic;"
        printf '\\set tivio_role %s\n' "$2"
        printf '\\set tivio_password %s\n' "$4"
        printf '%s\n' "ALTER ROLE :\"tivio_role\" WITH PASSWORD :'tivio_password';"
    } | tivio_psql \
        -q \
        -v ON_ERROR_STOP=1 \
        -U supabase_admin \
        -d "$1"
}

# tivio_storage_objects DB_NAME: every Storage object as one JSON line
# {bucket, name, version, mimetype, cacheControl}, the input of
# storage-xattrs.js repair.
tivio_storage_objects() {
    tivio_psql -U supabase_admin -d "$1" -v ON_ERROR_STOP=1 -Atc "select json_build_object('bucket', bucket_id, 'name', name, 'version', version, 'mimetype', metadata->>'mimetype', 'cacheControl', metadata->>'cacheControl') from storage.objects"
}

# tivio_repair_storage DB_NAME TEMP_DIR: Content-Type and Cache-Control from
# storage.objects for every Storage file that lacks them (files restored from
# a backup without their extended attributes are served as
# application/octet-stream with no-cache otherwise; Storage 1.60 and older
# answered HTTP 500).
# Idempotent: it only fills in what is missing, also while Storage runs. The
# caller defines storage_xattrs (aio/lib/storage-xattrs.js); the object
# list is a temporary file in TEMP_DIR, removed also when a step fails
# (REPAIR_OBJECTS names it for the caller's exit trap).
tivio_repair_storage() {
    REPAIR_OBJECTS=$(mktemp "$2/tivio-objects.XXXXXX") || return 1
    if tivio_storage_objects "$1" > "$REPAIR_OBJECTS" && storage_xattrs repair < "$REPAIR_OBJECTS"; then
        rm -f "$REPAIR_OBJECTS"
        return 0
    fi
    rm -f "$REPAIR_OBJECTS"
    return 1
}

# tivio_check_storage_object BACKEND_URL AVATAR_DIR REPAIR_COMMAND: a real
# object GET through Storage (the first catalog avatar, a PNG). Files without
# their metadata (extended attributes), e.g. after a restore with an older
# version, answer with Storage's fallback Content-Type
# application/octet-stream (Storage 1.60 and older: HTTP 500, ENODATA):
# REPAIR_COMMAND fixes that.
tivio_check_storage_object() {
    check_object=""
    for check_asset in "$2"/*.png; do
        [ -f "$check_asset" ] || continue
        check_object=$(basename "$check_asset")
        break
    done
    [ -n "$check_object" ] || return 0
    check_result=$(curl -sS -o /dev/null -w '%{http_code} %{content_type}' "${1%/}/storage/v1/object/public/avatars/$check_object" 2>/dev/null || true)
    check_lacks="its files lack their metadata (extended attributes), for example after a restore with an older version. Run: $3"
    case "$check_result" in
        "200 image/png" | "200 image/png;"*) echo "OK  Storage object (avatars/$check_object)" ;;
        "200 "*) die "Storage serves avatars/$check_object as ${check_result#200 }, not image/png: $check_lacks" ;;
        "400 "* | "404 "*) echo "WARN Storage object avatars/$check_object is missing (catalog avatars not seeded yet?)" >&2 ;;
        "500 "*) die "Storage answers HTTP 500 for avatars/$check_object: $check_lacks" ;;
        *) die "Storage object avatars/$check_object: HTTP ${check_result:-no answer}" ;;
    esac
}

# tivio_seed_avatars AVATAR_DIR STORAGE_OBJECT_URL SERVICE_ROLE_KEY: upload
# the catalog avatars (PNG files) that are not in the public avatars bucket
# yet. STORAGE_OBJECT_URL is the gateway's .../storage/v1/object.
tivio_seed_avatars() {
    avatar_dir=$1
    storage_url=$2
    service_role_key=$3
    command -v curl >/dev/null 2>&1 || die "curl is required to seed avatar assets"
    [ -d "$avatar_dir" ] || die "avatar seed directory is missing: $avatar_dir"
    [ -n "$service_role_key" ] || die "SERVICE_ROLE_KEY is not configured"

    asset_count=0
    uploaded_count=0
    # The service role key goes to curl in a header file (mktemp: mode 600),
    # not as an argument that the process list would show.
    avatar_headers=$(mktemp)
    printf 'apikey: %s\nAuthorization: Bearer %s\n' "$service_role_key" "$service_role_key" > "$avatar_headers"

    for asset in "$avatar_dir"/*.png; do
        [ -f "$asset" ] || continue
        object_name=$(basename "$asset")
        asset_count=$((asset_count + 1))
        object_url="$storage_url/public/avatars/$object_name"

        if curl -fsSI -o /dev/null "$object_url" 2>/dev/null; then
            continue
        fi

        avatar_response=$(mktemp)
        if ! curl --fail-with-body -sS -o "$avatar_response" \
            -X POST \
            -H "@$avatar_headers" \
            -H "Content-Type: image/png" \
            -H "Cache-Control: public, max-age=31536000, immutable" \
            -H "x-upsert: true" \
            --data-binary "@$asset" \
            "$storage_url/avatars/$object_name"; then
            echo "ERROR: failed to upload avatar asset: $object_name" >&2
            if [ -s "$avatar_response" ]; then
                echo "Storage API response:" >&2
                cat "$avatar_response" >&2
                echo >&2
            fi
            rm -f "$avatar_response" "$avatar_headers"
            return 1
        fi
        rm -f "$avatar_response"
        uploaded_count=$((uploaded_count + 1))
    done
    rm -f "$avatar_headers"

    [ "$asset_count" -gt 0 ] || die "avatar seed directory contains no PNG assets"
    echo "OK  Avatar catalog assets ($asset_count present, $uploaded_count uploaded)"
}

# tivio_check_services TIVIO_URL BACKEND_URL ANON_KEY DISCOVERY_URL
# DISCOVERY_KEY: Tivio, the discovery answer (it must name DISCOVERY_URL and
# DISCOVERY_KEY), Auth, REST, Storage and the Edge Functions.
tivio_check_services() {
    checked_tivio_url=$1
    checked_backend_url=$2
    anon_key=$3
    expected_discovery_url=$4
    expected_discovery_key=$5

    curl -fsS -o /dev/null "${checked_tivio_url%/}/manage/healthz"
    echo "OK  Tivio"

    if ! discovery_response=$(curl -fsS "${checked_backend_url%/}/.well-known/nuvio"); then
        die "Backend discovery endpoint is unavailable"
    fi
    printf '%s' "$discovery_response" | grep -Fq '"version":1' || die "Backend discovery version is invalid"
    printf '%s' "$discovery_response" | grep -Fq '"service":"nuvio"' || die "Backend discovery service is invalid"
    printf '%s' "$discovery_response" | grep -Fq "\"backend_url\":\"$expected_discovery_url\"" || die "Backend discovery URL does not match SUPABASE_PUBLIC_URL"
    printf '%s' "$discovery_response" | grep -Fq "\"publishable_key\":\"$expected_discovery_key\"" || die "Backend discovery publishable key is invalid"
    echo "OK  Backend Discovery"

    curl -fsS -o /dev/null -H "apikey: $anon_key" "$checked_backend_url/auth/v1/health"
    echo "OK  Auth"
    curl -fsS -o /dev/null -X POST -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" "$checked_backend_url/rest/v1/rpc/health_ping"
    echo "OK  Database and REST API"
    curl -fsS -o /dev/null -H "apikey: $anon_key" "$checked_backend_url/storage/v1/status"
    echo "OK  Storage"
    curl -fsS -o /dev/null -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" "$checked_backend_url/functions/v1/health-check"
    echo "OK  Edge Functions"
}

# tivio_check_signup DISABLE_SIGNUP HOW_TO_FIX: a deployment with a domain is
# reachable from the internet, so anyone could create an account through
# GoTrue's public sign-up unless it is disabled.
tivio_check_signup() {
    if [ "$1" = "true" ]; then
        echo "OK  Public sign-up disabled"
    else
        echo "WARN DISABLE_SIGNUP is not true: anyone who can reach this domain can create an account." >&2
        echo "     $2 (see https://arrgh106.github.io/Tivio/guides/accounts-and-profiles/)." >&2
    fi
}
