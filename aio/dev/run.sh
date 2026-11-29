#!/bin/sh
# Developer mode: the Tivio image running locally with demo data, and the
# Tivio service rebuilt from this checkout and swapped in without building
# the image again. See CONTRIBUTING.md ("Preview web UI changes").
#
# Usage (from Git Bash on Windows, WSL, Linux or macOS):
#   aio/dev/run.sh            the same as "up"
#   aio/dev/run.sh up         build Tivio, start the container if it is not
#                             running (fresh /config, demo data), swap the
#                             new build in and restart only the tivio service
#   aio/dev/run.sh reload     build Tivio and swap it in (container running)
#   aio/dev/run.sh watch      reload on every change under services/tivio
#   aio/dev/run.sh logs       follow the container log
#   aio/dev/run.sh down       remove the container and its /config (the
#                             build caches stay)
#   aio/dev/run.sh clean      "down" plus the build caches
#
# Settings (environment):
#   TIVIO_DEV_IMAGE  the image (default tivio:dev; built with aio/build.sh
#                    when it is missing, AIO_TAGS=tivio:dev)
#   TIVIO_DEV_PORT   local port of the web UI (default 8089, bound to
#                    127.0.0.1 only): http://localhost:8089/manage
#
# What it creates, all labelled tivio.dev=1 and removed by down/clean:
#   container tivio-dev; volumes tivio-dev-config (/config), tivio-dev-bin
#   (the build, mounted read-only over /opt/tivio/bin), tivio-dev-cargo and
#   tivio-dev-target (the cargo caches of the builder container).
#
# Nothing in the image knows about this mode: the container is the shipped
# image with its own init, users and /config checks; only the Tivio program
# is replaced, read-only and owned by root as in the image. The /config is a
# fresh volume of this script and the demo secret key is public, so never
# point this at a real installation.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname "$0")/../.." && pwd)
cd "$ROOT"

IMAGE=${TIVIO_DEV_IMAGE:-tivio:dev}
PORT=${TIVIO_DEV_PORT:-8089}
NAME=tivio-dev
VOL_CONFIG=tivio-dev-config
VOL_BIN=tivio-dev-bin
VOL_CARGO=tivio-dev-cargo
VOL_TARGET=tivio-dev-target
# The builder of services/tivio/Dockerfile (Debian 12, the glibc of the
# image's Tivio libraries).
BUILDER=rust:1-bookworm
LABEL=tivio.dev=1
# The key the sealed credentials of scripts/screenshots/seed-demo.sql are
# encrypted with (public, see scripts/screenshots/README.md).
DEMO_SECRET_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff

# Git Bash: no path conversion of container paths; the source as C:/...
MSYS_NO_PATHCONV=1
export MSYS_NO_PATHCONV
SRC_HOST=$(pwd -W 2>/dev/null || pwd)/services/tivio

die() {
    echo "aio/dev: error: $*" >&2
    exit 1
}

info() {
    echo "aio/dev: $*"
}

case "$PORT" in
    "" | *[!0-9]*) die "TIVIO_DEV_PORT must be a port number" ;;
esac

# now_ms: milliseconds since the epoch (seconds where date has no %N).
now_ms() {
    ms=$(date +%s%3N 2>/dev/null) || ms=
    case "$ms" in
        "" | *[!0-9]*) echo $(($(date +%s) * 1000)) ;;
        *) echo "$ms" ;;
    esac
}

# ours KIND NAME: true when the container or volume NAME exists and carries
# the label of this script; dies when it exists without it (never touch
# something this script did not create).
ours() {
    value=$(docker "$1" inspect -f '{{index .Config.Labels "tivio.dev"}}' "$2" 2>/dev/null) ||
        value=$(docker "$1" inspect -f '{{index .Labels "tivio.dev"}}' "$2" 2>/dev/null) ||
        return 1
    [ "$value" = 1 ] || die "$1 $2 exists but was not created by aio/dev/run.sh; remove or rename it first"
}

volume() {
    ours volume "$1" || docker volume create --label "$LABEL" "$1" >/dev/null
}

running() {
    ours container "$NAME" &&
        [ "$(docker container inspect -f '{{.State.Running}}' "$NAME")" = true ]
}

# tailwind: assets/app.css from tailwind.css and the templates, on the host
# (the builder has no Tailwind; build.rs then compiles in the file it finds).
tailwind() {
    for bin in "${TAILWIND_BIN:-}" services/tivio/tools/tailwindcss services/tivio/tools/tailwindcss.exe; do
        if [ -z "$bin" ] || [ ! -f "$bin" ]; then continue; fi
        case "$bin" in /*) ;; *) bin=$ROOT/$bin ;; esac
        (cd services/tivio && "$bin" --input tailwind.css --output assets/app.css --minify 2>/dev/null) ||
            die "Tailwind failed ($bin)"
        return 0
    done
    info "no Tailwind binary (services/tivio/tools/tailwindcss[.exe]); using the committed assets/app.css"
}

# build: Tivio (dev profile, dependencies optimised) in the builder container
# with cached registry and target volumes; the result is copied into the bin
# volume as /opt/tivio/bin/tivio (replaced by rename, root:root 0755).
build() {
    volume "$VOL_CARGO"
    volume "$VOL_TARGET"
    volume "$VOL_BIN"
    tailwind
    docker run --rm --label "$LABEL" \
        -v "$SRC_HOST:/src:ro" \
        -v "$VOL_CARGO:/usr/local/cargo/registry" \
        -v "$VOL_TARGET:/target" \
        -v "$VOL_BIN:/out" \
        -e CARGO_TARGET_DIR=/target \
        -e CARGO_PROFILE_DEV_DEBUG=0 \
        -e CARGO_TERM_COLOR=always \
        -w /src \
        "$BUILDER" sh -c '
            set -eu
            cargo build --locked --config "profile.dev.package.\"*\".opt-level=2"
            install -m 0755 /target/debug/tivio /out/tivio.new
            mv -f /out/tivio.new /out/tivio
        ' || die "cargo build failed"
}

# service_state: "PID READY" of the tivio s6 service.
service_state() {
    docker exec "$NAME" /command/s6-svstat -o pid,ready /run/service/tivio
}

# swap: restart only the tivio service and wait until the new process is
# ready (the image's own readiness check).
swap() {
    before=$(service_state)
    docker exec "$NAME" /command/s6-svc -r /run/service/tivio
    tries=0
    while :; do
        state=$(service_state)
        if [ "${state% *}" != "${before% *}" ] && [ "${state#* }" = true ]; then
            break
        fi
        tries=$((tries + 1))
        [ "$tries" -lt 300 ] || die "tivio not ready after the restart; see aio/dev/run.sh logs"
        sleep 0.2
    done
}

# start: the container from the image with a fresh /config, demo data.
start() {
    if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
        [ "$IMAGE" = tivio:dev ] || die "image $IMAGE not found"
        info "building the image tivio:dev (aio/build.sh, takes a while once)"
        AIO_TAGS=tivio:dev ./aio/build.sh --load
    fi
    if ours container "$NAME"; then
        docker rm -f "$NAME" >/dev/null
    fi
    volume "$VOL_CONFIG"
    docker run -d --name "$NAME" --label "$LABEL" \
        -p "127.0.0.1:$PORT:80" \
        -v "$VOL_CONFIG:/config" \
        -v "$VOL_BIN:/opt/tivio/bin:ro" \
        -e TIVIO_PUBLIC_URL="http://localhost:$PORT" \
        -e TIVIO_SECRET_KEY="$DEMO_SECRET_KEY" \
        "$IMAGE" >/dev/null
    info "waiting for the container (the first start initialises the database)"
    tries=0
    while :; do
        state=$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")
        case "$state" in
            "running healthy") break ;;
            exited*) docker logs --tail 40 "$NAME" >&2; die "the container stopped ($state)" ;;
        esac
        tries=$((tries + 1))
        [ "$tries" -lt 400 ] || die "the container is not healthy after 10 minutes ($state)"
        sleep 1.5
    done
}

# container_psql [PSQL_ARG...]: psql as supabase_admin in the container,
# SQL on stdin.
container_psql() {
    # shellcheck disable=SC2016
    docker exec -i "$NAME" sh -c '
        set -eu
        . /run/tivio/runtime.env
        PGPASSWORD=$POSTGRES_PASSWORD exec psql -q -X -v ON_ERROR_STOP=1 -h /var/run/postgresql -U supabase_admin -d postgres "$@"
    ' sh "$@"
}

# seed: the demo data, unless the database already has it. The check is the
# database itself (anna@example.com with a password), not a marker: both
# files are single transactions, so a failed load leaves nothing behind and
# the next "up" loads again; demo-logins.sql may run again (idempotent).
seed() {
    have=$(echo "SELECT count(*) FROM auth.users WHERE email = 'anna@example.com' AND encrypted_password <> '';" |
        container_psql -tA) || die "cannot query the demo database"
    [ "$have" = 1 ] && return 0
    have_users=$(echo "SELECT count(*) FROM auth.users WHERE email = 'anna@example.com';" |
        container_psql -tA) || die "cannot query the demo database"
    if [ "$have_users" = 0 ]; then
        info "loading the demo data (scripts/screenshots/seed-demo.sql)"
        container_psql >/dev/null < scripts/screenshots/seed-demo.sql ||
            die "loading the demo data failed (nothing was loaded; run aio/dev/run.sh up again)"
    fi
    container_psql >/dev/null < aio/dev/demo-logins.sql ||
        die "setting the demo passwords failed (run aio/dev/run.sh up again)"
}

ready_message() {
    info "ready: http://localhost:$PORT/manage (anna@example.com / tivio-demo)"
}

reload() {
    running || die "the container is not running; start it with aio/dev/run.sh up"
    t0=$(now_ms)
    build
    t1=$(now_ms)
    swap
    t2=$(now_ms)
    info "build $((t1 - t0)) ms, restart $((t2 - t1)) ms"
}

# changed STAMP: true when a source file is newer than STAMP (assets/app.css
# is generated by tailwind, so it does not count).
changed() {
    [ -n "$(find services/tivio/src services/tivio/templates services/tivio/assets \
        services/tivio/tailwind.css services/tivio/build.rs services/tivio/Cargo.toml \
        services/tivio/Cargo.lock -newer "$1" ! -path services/tivio/assets/app.css \
        -type f -print 2>/dev/null | head -n 1)" ]
}

cmd=${1:-up}
case "$cmd" in
    up)
        build
        if running; then
            swap
        else
            start
        fi
        seed
        ready_message
        ;;
    reload)
        reload
        ;;
    watch)
        running || die "the container is not running; start it with aio/dev/run.sh up"
        stamp=$(mktemp "${TMPDIR:-/tmp}/tivio-dev-watch.XXXXXX")
        trap 'rm -f "$stamp"' EXIT
        trap 'exit 130' INT TERM
        info "watching services/tivio (Ctrl+C stops)"
        while :; do
            if changed "$stamp"; then
                touch "$stamp"
                # In a subshell: a failed build ends it (die), not the watch;
                # the running service keeps the previous build.
                if (reload); then
                    ready_message
                else
                    info "build or restart failed; the previous build keeps running; waiting for the next change"
                fi
            fi
            sleep 1
        done
        ;;
    logs)
        exec docker logs -f "$NAME"
        ;;
    down | clean)
        if ours container "$NAME"; then
            docker rm -f "$NAME" >/dev/null
        fi
        vols="$VOL_CONFIG $VOL_BIN"
        [ "$cmd" = clean ] && vols="$vols $VOL_CARGO $VOL_TARGET"
        for vol in $vols; do
            if ours volume "$vol"; then
                docker volume rm "$vol" >/dev/null
            fi
        done
        info "removed ($cmd); the image $IMAGE stays (docker image rm $IMAGE)"
        ;;
    *)
        sed -n '2,/^set -eu/p' "$0" | sed -e '$d' -e 's/^# \{0,1\}//'
        exit 2
        ;;
esac
