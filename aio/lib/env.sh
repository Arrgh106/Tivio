# shellcheck shell=sh
# Shared shell functions: settings files and value checks.
#
# Sourced by the All-in-One scripts (aio/rootfs/usr/local/lib/tivio-aio:
# common.sh) and the unit tests. Callers define die MESSAGE (print and exit).
#
# Settings files (aio/defaults.env, /config/secrets.env, ...): one KEY=value
# per line, the value unquoted up to the end of the line.

# envfile_get FILE KEY: the value of the last KEY= line (a later duplicate
# wins, as in the runtime settings of init), empty when there is none.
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


# tivio_check_log_setting FILE: FILE holds KEY=value lines, later ones win.
# An empty RUST_LOG, or one with other characters than a log filter has
# (warned about, the value not printed), is removed from FILE.
tivio_check_log_setting() {
    log_setting_value=$(grep '^RUST_LOG=' "$1" | tail -n 1 | cut -d= -f2-)
    case "$log_setting_value" in
        "") ;;
        *[!A-Za-z0-9_=,:.-]*) echo "tivio-aio: warning: ignoring RUST_LOG: only letters, digits and _ = , : . - are allowed" >&2 ;;
        *) return 0 ;;
    esac
    # grep's status 1: no line is left.
    grep -v '^RUST_LOG=' "$1" > "$1.checked" || [ "$?" -eq 1 ]
    mv "$1.checked" "$1"
}
