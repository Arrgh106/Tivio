# shellcheck shell=sh
# The Root account in the smoke tests: the setup over HTTP (spec
# docs/superpowers/specs/2026-11-30-root-konto-design.md) and the checks of
# the web sessions. Source it; every function returns non-zero with a
# message on stderr instead of exiting.
#
#   tivio_log_setup_code CONTAINER   the newest setup code in docker logs
#   tivio_redirect URL [COOKIE]      "STATUS PATH" of a GET (PATH of its
#                                    Location, empty without one)
#   tivio_root_setup URL CONTAINER USERNAME PASSWORD
#                                    setup mode checked, the code of
#                                    tivio setup-code (the same as in the
#                                    log), the setup form sent; prints the
#                                    Root cookie (tivio_root=...)
#   tivio_sign_in URL NAME PASSWORD  the login form (an e-mail address or
#                                    the Root username); prints the session
#                                    cookie (tivio_session=... or
#                                    tivio_root=...)
#   tivio_signed_in URL COOKIE       the login page sends the session on to
#                                    the overview (/manage) or, for Root, to
#                                    the administration; a 303 to the setup
#                                    page does not count

# tivio_log_setup_code CONTAINER
tivio_log_setup_code() {
    docker logs "$1" 2>&1 | sed -n 's/.*TIVIO EINRICHTUNGSCODE: \([0-9A-Z-]*\) ====.*/\1/p' | tail -n 1
}

# tivio_redirect URL [COOKIE]
tivio_redirect() {
    redirect_out=$(curl -sS -o /dev/null -w '%{http_code} %{redirect_url}' ${2:+-H "Cookie: $2"} "$1") || return 1
    redirect_status=${redirect_out%% *}
    redirect_location=${redirect_out#* }
    # Only the path: curl makes the Location absolute.
    case "$redirect_location" in
        http://*|https://*) redirect_location="/${redirect_location#*://*/}" ;;
    esac
    printf '%s %s\n' "$redirect_status" "$redirect_location"
}

# tivio_cookie_of HEADERS NAME: the value NAME=... of the last Set-Cookie
# for NAME in the header file HEADERS (empty when it is cleared or missing).
tivio_cookie_of() {
    tr -d '\r' < "$1" | sed -n "s/^[Ss]et-[Cc]ookie: \($2=[^;]*\).*/\1/p" | tail -n 1 | grep -v "^$2=\$" || true
}

# tivio_root_setup URL CONTAINER USERNAME PASSWORD
tivio_root_setup() {
    setup_state=$(tivio_redirect "$1/manage/anmelden") || return 1
    if [ "$setup_state" != "303 /manage/einrichtung" ]; then
        echo "not in setup mode: /manage/anmelden answers $setup_state" >&2
        return 1
    fi
    setup_code=$(docker exec "$2" tivio setup-code 2>/dev/null) || {
        echo "tivio setup-code failed" >&2
        return 1
    }
    setup_log_code=$(tivio_log_setup_code "$2")
    if [ -z "$setup_code" ] || [ "$setup_code" != "$setup_log_code" ]; then
        echo "the code of tivio setup-code ($setup_code) is not the one in the log ($setup_log_code)" >&2
        return 1
    fi
    setup_headers=$(mktemp)
    setup_status=$(curl -sS -o /dev/null -D "$setup_headers" -w '%{http_code}' -X POST \
        --data-urlencode "code=$setup_code" \
        --data-urlencode "username=$3" \
        --data-urlencode "password=$4" \
        --data-urlencode "password_confirm=$4" \
        "$1/manage/einrichtung") || setup_status=000
    setup_cookie=$(tivio_cookie_of "$setup_headers" tivio_root)
    rm -f "$setup_headers"
    if [ "$setup_status" != 303 ] || [ -z "$setup_cookie" ]; then
        echo "Root setup: HTTP $setup_status, no Root cookie" >&2
        return 1
    fi
    printf '%s\n' "$setup_cookie"
}

# tivio_sign_in URL NAME PASSWORD
tivio_sign_in() {
    sign_in_headers=$(mktemp)
    sign_in_status=$(curl -sS -o /dev/null -D "$sign_in_headers" -w '%{http_code}' -X POST \
        --data-urlencode "email=$2" --data-urlencode "password=$3" \
        "$1/manage/anmelden") || sign_in_status=000
    case "$2" in
        *@*) sign_in_cookie=$(tivio_cookie_of "$sign_in_headers" tivio_session) ;;
        *) sign_in_cookie=$(tivio_cookie_of "$sign_in_headers" tivio_root) ;;
    esac
    rm -f "$sign_in_headers"
    if [ "$sign_in_status" != 303 ] || [ -z "$sign_in_cookie" ]; then
        echo "sign-in of $2: HTTP $sign_in_status, no session cookie" >&2
        return 1
    fi
    printf '%s\n' "$sign_in_cookie"
}

# tivio_signed_in URL COOKIE
tivio_signed_in() {
    case "$(tivio_redirect "$1/manage/anmelden" "$2")" in
        "303 /manage"|"303 /manage/verwaltung") return 0 ;;
        *) return 1 ;;
    esac
}
