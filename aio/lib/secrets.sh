# shellcheck shell=sh
# Shared shell functions: deployment secrets.
#
# Sourced by the All-in-One scripts (common.sh) and the unit tests. Needs
# env.sh and openssl. Callers define die MESSAGE.
#
# Only missing secrets are generated: a key that is empty or still has the
# placeholder generate-me of aio/defaults.env. Existing values are never
# changed, so an imported installation keeps its sign-ins and stored
# credentials.

# The deployment secrets, as in aio/defaults.env.
TIVIO_SECRET_NAMES="POSTGRES_PASSWORD JWT_SECRET ANON_KEY SERVICE_ROLE_KEY S3_PROTOCOL_ACCESS_KEY_ID S3_PROTOCOL_ACCESS_KEY_SECRET TIVIO_SECRET_KEY TIVIO_DB_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD"

# tivio_secret_missing VALUE: true for an empty value or the placeholder.
tivio_secret_missing() {
    case "$1" in
        ""|generate-me) return 0 ;;
    esac
    return 1
}

tivio_base64_url_encode() {
    openssl enc -base64 -A | tr '+/' '-_' | tr -d '='
}

# tivio_sign_token SECRET ROLE ISSUED_AT EXPIRES_AT: an HS256 API key (JWT)
# for the role, like Supabase's anon and service_role keys.
tivio_sign_token() {
    sign_secret=$1
    sign_header=$(printf '%s' '{"alg":"HS256","typ":"JWT"}' | tivio_base64_url_encode)
    sign_payload=$(printf '{"role":"%s","iss":"supabase","iat":%s,"exp":%s}' "$2" "$3" "$4" | tivio_base64_url_encode)
    sign_content="${sign_header}.${sign_payload}"
    sign_signature=$(printf '%s' "$sign_content" | openssl dgst -binary -sha256 -hmac "$sign_secret" | tivio_base64_url_encode)
    printf '%s.%s' "$sign_content" "$sign_signature"
}

# tivio_token_signed_by SECRET TOKEN: true when TOKEN is an HS256 JWT whose
# signature matches SECRET.
tivio_token_signed_by() {
    verify_secret=$1
    verify_token=$2
    case "$verify_token" in
        *.*.*) ;;
        *) return 1 ;;
    esac
    verify_content=${verify_token%.*}
    verify_signature=${verify_token##*.}
    verify_expected=$(printf '%s' "$verify_content" | openssl dgst -binary -sha256 -hmac "$verify_secret" | tivio_base64_url_encode)
    [ "$verify_signature" = "$verify_expected" ]
}

# tivio_fill_secret FILE KEY BYTES: generate KEY (BYTES random bytes as hex)
# when it is missing. Sets tivio_secret_generated to 1 or 0.
tivio_fill_secret() {
    tivio_secret_generated=0
    tivio_secret_missing "$(envfile_get "$1" "$2" 2>/dev/null || true)" || return 0
    command -v openssl >/dev/null 2>&1 || die "openssl is required to generate $2"
    envfile_set "$1" "$2" "$(openssl rand -hex "$3")"
    tivio_secret_generated=1
}

# tivio_fill_secrets FILE: generate every missing deployment secret in FILE.
# ANON_KEY and SERVICE_ROLE_KEY are signed with JWT_SECRET; keys that are
# present must already be signed with it. Sets tivio_generated_secrets to
# the names of the generated keys.
tivio_fill_secrets() {
    fill_file=$1
    tivio_generated_secrets=""
    command -v openssl >/dev/null 2>&1 || die "openssl is required"

    fill_jwt_secret=$(envfile_get "$fill_file" JWT_SECRET 2>/dev/null || true)
    if tivio_secret_missing "$fill_jwt_secret"; then
        for fill_key in ANON_KEY SERVICE_ROLE_KEY; do
            if ! tivio_secret_missing "$(envfile_get "$fill_file" "$fill_key" 2>/dev/null || true)"; then
                die "$fill_key is set but JWT_SECRET is missing; set the JWT_SECRET it was signed with"
            fi
        done
        fill_jwt_secret=$(openssl rand -hex 32)
        envfile_set "$fill_file" JWT_SECRET "$fill_jwt_secret"
        tivio_generated_secrets="$tivio_generated_secrets JWT_SECRET"
    fi

    fill_issued_at=$(date +%s)
    fill_expires_at=$((fill_issued_at + 5 * 365 * 24 * 60 * 60))
    for fill_pair in ANON_KEY:anon SERVICE_ROLE_KEY:service_role; do
        fill_key=${fill_pair%%:*}
        fill_role=${fill_pair#*:}
        fill_token=$(envfile_get "$fill_file" "$fill_key" 2>/dev/null || true)
        if tivio_secret_missing "$fill_token"; then
            envfile_set "$fill_file" "$fill_key" "$(tivio_sign_token "$fill_jwt_secret" "$fill_role" "$fill_issued_at" "$fill_expires_at")"
            tivio_generated_secrets="$tivio_generated_secrets $fill_key"
        elif ! tivio_token_signed_by "$fill_jwt_secret" "$fill_token"; then
            die "$fill_key is not signed with JWT_SECRET; use the keys of the same installation"
        fi
    done

    # Tivio: TIVIO_SECRET_KEY encrypts stored source credentials and session
    # cookies (64 hex), TIVIO_DB_PASSWORD is the tivio_app role's (48 hex).
    # AUTH_DB_PASSWORD, REST_DB_PASSWORD and STORAGE_DB_PASSWORD are the
    # database roles of GoTrue, PostgREST and Storage (48 hex each,
    # tivio_set_service_passwords in instance.sh); POSTGRES_PASSWORD stays
    # supabase_admin's and postgres's, which no service but the database gets.
    for fill_secret in POSTGRES_PASSWORD:24 S3_PROTOCOL_ACCESS_KEY_ID:16 S3_PROTOCOL_ACCESS_KEY_SECRET:32 TIVIO_SECRET_KEY:32 TIVIO_DB_PASSWORD:24 AUTH_DB_PASSWORD:24 REST_DB_PASSWORD:24 STORAGE_DB_PASSWORD:24; do
        tivio_fill_secret "$fill_file" "${fill_secret%%:*}" "${fill_secret#*:}"
        if [ "$tivio_secret_generated" -eq 1 ]; then
            tivio_generated_secrets="$tivio_generated_secrets ${fill_secret%%:*}"
        fi
    done
    tivio_generated_secrets=${tivio_generated_secrets# }
}
