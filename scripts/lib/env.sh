# shellcheck shell=sh
# Shared shell functions: settings files and value checks.
#
# Sourced by ./tivio, scripts/generate-secrets.sh and the All-in-One image
# (aio/), so that both variants read and check settings the same way.
# Callers define die MESSAGE (print and exit).
#
# Settings files are written like .env: one KEY=value per line, the value
# unquoted up to the end of the line.

# envfile_get FILE KEY: the value of the last KEY= line (a later duplicate
# wins, as in Docker Compose and the All-in-One runtime settings), empty
# when there is none.
envfile_get() {
    grep "^$2=" "$1" | tail -n 1 | cut -d= -f2-
}

# envfile_set FILE KEY VALUE: replace the KEY= line or append one. The file
# is rewritten through a temporary file next to it and keeps mode 600.
envfile_set() {
    envfile=$1
    envfile_key=$2
    envfile_value=$3
    envfile_temp=$(mktemp "$(dirname "$envfile")/$(basename "$envfile").tmp.XXXXXX")
    envfile_found=0

    while IFS= read -r envfile_line || [ -n "$envfile_line" ]; do
        case "$envfile_line" in
            "$envfile_key="*)
                printf '%s=%s\n' "$envfile_key" "$envfile_value"
                envfile_found=1
                ;;
            *) printf '%s\n' "$envfile_line" ;;
        esac
    done < "$envfile" > "$envfile_temp"

    if [ "$envfile_found" -eq 0 ]; then
        printf '%s=%s\n' "$envfile_key" "$envfile_value" >> "$envfile_temp"
    fi

    chmod 600 "$envfile_temp"
    mv "$envfile_temp" "$envfile"
}

validate_http_url() {
    value=$1
    label=$2
    case "$value" in
        ""|*[[:space:]]*) die "$label must be an http:// or https:// URL without spaces" ;;
        http://*|https://*) ;;
        *) die "$label must be an http:// or https:// URL" ;;
    esac
}

normalize_domain() {
    domain_to_normalize=$1
    domain_to_normalize=${domain_to_normalize#http://}
    domain_to_normalize=${domain_to_normalize#https://}
    domain_to_normalize=${domain_to_normalize%/}
    case "$domain_to_normalize" in
        ""|*/*|*:*|*[!A-Za-z0-9.-]*|.*|*.|-*|*-)
            die "domain must be a valid hostname without scheme, path, or port"
            ;;
    esac
    printf '%s\n' "$domain_to_normalize"
}

validate_proxy_mode() {
    case "$1" in
        bundled|external) ;;
        *) die "proxy mode must be bundled or external" ;;
    esac
}

validate_port() {
    port_to_validate=$1
    label=$2
    case "$port_to_validate" in
        ""|*[!0-9]*) die "$label must be a port number" ;;
    esac
    if [ "$port_to_validate" -lt 1 ] || [ "$port_to_validate" -gt 65535 ]; then
        die "$label must be between 1 and 65535"
    fi
}
