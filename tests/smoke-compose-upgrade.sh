#!/bin/sh
# Upgrade test: an existing Compose installation from before the switch to
# the Caddy API gateway (Kong, Supavisor) is updated in place, the way
# operations/updating.md describes it: the checkout moves to the new code
# (`git pull`), .env and the data stay, then the new launcher runs.
#
# The old Kong and Supavisor containers keep running after the update and
# hold the gateway and Postgres ports. Each of `./tivio down`, `./tivio
# backup` and `./tivio up` of the new launcher must cope with them on its
# own and leave no kong or supavisor container behind:
#
#  1. old stack up -> new ./tivio down: no container of the project is left.
#  2. old stack up -> new ./tivio backup: succeeds (with a key fingerprint),
#     the stack runs again on the gateway, no kong/supavisor.
#  3. old stack up -> new ./tivio up: succeeds, no kong/supavisor, then a
#     second ./tivio backup and ./tivio down.
#
# The installation is a local one (no domain, so the launcher's doctor can
# check every route without DNS). Its .env runs the Tivio service image
# TIVIO_IMAGE (default tivio:local), a local build of services/tivio:
# ghcr.io/arrgh106/tivio, the default of the old .env, is the All-in-One image
# now. The orphans are the same in every proxy mode; the external mode only
# adds the edge Caddy.
#
# Run from the repository root; OLD_REF must be in the clone (full history):
#   docker build -t tivio:local services/tivio
#   ./tests/smoke-compose-upgrade.sh [OLD_REF]
# OLD_REF defaults to 733a870, the last commit with Kong and Supavisor. The
# test uses the host ports 3000 (Tivio), 8000 (gateway/Kong), 5432
# (Postgres/Supavisor) and 6543; they must be free.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

OLD_REF=${1:-733a870}
# Its own Compose project (compose.yml names it "tivio"), so the test never
# touches another Tivio stack on the same Docker host.
PROJECT=tivio-upgrade
COMPOSE_PROJECT_NAME=$PROJECT
export COMPOSE_PROJECT_NAME

fail() {
    echo "FAIL $*" >&2
    exit 1
}
pass() {
    echo "PASS $*"
}

old_commit=$(git rev-parse --verify -q "$OLD_REF^{commit}") ||
    fail "$OLD_REF is not in this clone; fetch the full history (actions/checkout fetch-depth: 0)"
new_commit=$(git rev-parse --verify HEAD)
TIVIO_IMAGE=${TIVIO_IMAGE:-tivio:local}
docker image inspect "$TIVIO_IMAGE" >/dev/null 2>&1 ||
    fail "no image $TIVIO_IMAGE; build it first: docker build -t $TIVIO_IMAGE services/tivio"
git cat-file -e "$old_commit:volumes/api/kong.yml" 2>/dev/null ||
    fail "$OLD_REF has no Kong configuration; it is not a Kong-era commit"
# The cleanup removes every container of the project: start only from none.
[ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$PROJECT")" ] ||
    fail "the Compose project $PROJECT already has containers; remove them first"

BASE=$(mktemp -d "${TMPDIR:-/tmp}/tivio-upgrade.XXXXXX")
WORK=$BASE/tivio

cleanup() {
    status=$?
    if [ -d "$WORK" ]; then
        if [ "$status" -ne 0 ]; then
            (cd "$WORK" && docker compose ps -a && docker compose logs --tail 80) || true
        fi
        # Whatever revision is checked out: remove every container of the
        # project, then the data the containers wrote (owned by their users).
        ids=$(docker ps -aq --filter "label=com.docker.compose.project=$PROJECT")
        # shellcheck disable=SC2086
        [ -z "$ids" ] || docker rm -f $ids >/dev/null 2>&1 || true
        nets=$(docker network ls -q --filter "label=com.docker.compose.project=$PROJECT")
        # shellcheck disable=SC2086
        [ -z "$nets" ] || docker network rm $nets >/dev/null 2>&1 || true
        vols=$(docker volume ls -q --filter "label=com.docker.compose.project=$PROJECT")
        # shellcheck disable=SC2086
        [ -z "$vols" ] || docker volume rm $vols >/dev/null 2>&1 || true
        docker run --rm -v "$WORK:/work" alpine:3.22.1 \
            sh -c 'rm -rf /work/volumes /work/backups' >/dev/null 2>&1 || true
    fi
    git -C "$ROOT" worktree remove --force "$WORK" >/dev/null 2>&1 || true
    git -C "$ROOT" worktree prune >/dev/null 2>&1 || true
    rm -rf "$BASE" 2>/dev/null || true
    exit "$status"
}
trap cleanup 0
trap 'exit 1' 1 2 15

project_services() {
    docker ps -a --filter "label=com.docker.compose.project=$PROJECT" \
        --format '{{.Label "com.docker.compose.service"}}' | sort
}

assert_no_legacy_containers() {
    legacy=$(project_services | grep -Ex 'kong|supavisor|studio|meta|realtime' || true)
    [ -z "$legacy" ] || fail "$1: old containers left: $(printf '%s' "$legacy" | tr '\n' ' ')"
}

assert_gateway_running() {
    state=$(docker ps --filter "label=com.docker.compose.project=$PROJECT" \
        --filter "label=com.docker.compose.service=gateway" --format '{{.Status}}')
    case "$state" in
        *healthy*) ;;
        *) fail "$1: the gateway is not running and healthy (status: ${state:-none})" ;;
    esac
    not_running=$(docker ps -a --filter "label=com.docker.compose.project=$PROJECT" \
        --format '{{.Label "com.docker.compose.service"}} {{.State}}' | awk '$2 != "running" { print $1 }')
    [ -z "$not_running" ] || fail "$1: services not running: $(printf '%s' "$not_running" | tr '\n' ' ')"
}

# The fingerprint is what the All-in-One restore needs (install/all-in-one.md).
assert_backup_with_fingerprint() {
    backup=$(find "$WORK/backups" -mindepth 1 -maxdepth 1 -type d -newer "$1" | sort | tail -n 1)
    [ -n "$backup" ] || fail "$2: no new backup under backups/"
    grep -q '^KEY_FINGERPRINT=' "$backup/manifest.env" ||
        fail "$2: the backup has no key fingerprint"
    # The object metadata of the Storage files (extended attributes).
    grep -q '^{"format":"tivio-storage-xattrs","version":1}$' "$backup/storage-xattrs.jsonl" ||
        fail "$2: the backup has no Storage metadata (storage-xattrs.jsonl)"
}

# The old launcher and Compose files: no versions.env there yet.
old_stack_up() {
    git -C "$WORK" checkout -q --detach "$old_commit"
    (
        cd "$WORK"
        unset COMPOSE_ENV_FILES
        ./tivio up
    ) || fail "$1: the old stack ($OLD_REF) did not start"
    project_services | grep -qx kong || fail "$1: the old stack runs no kong"
    project_services | grep -qx supavisor || fail "$1: the old stack runs no supavisor"
    git -C "$WORK" checkout -q --detach "$new_commit"
}

new_tivio() {
    (cd "$WORK" && ./tivio "$@")
}

git worktree add -q --detach "$WORK" "$old_commit"
(
    cd "$WORK"
    unset COMPOSE_ENV_FILES
    ./tivio setup --catalog-url https://catalog.selfhost.test/manifest.json --no-import-account
) || fail "old setup ($OLD_REF)"
# The old and the new launcher read TIVIO_IMAGE from this .env.
sed -i '/^TIVIO_IMAGE=/d' "$WORK/.env"
printf 'TIVIO_IMAGE=%s\n' "$TIVIO_IMAGE" >> "$WORK/.env"

# 1. down
old_stack_up "down"
new_tivio down || fail "./tivio down after the update"
left=$(project_services)
[ -z "$left" ] || fail "./tivio down left containers: $(printf '%s' "$left" | tr '\n' ' ')"
pass "./tivio down after the update removes Kong and Supavisor too"

# 2. backup (Task 7: the Compose backup for the move must come from the new
# launcher, so it has a key fingerprint)
old_stack_up "backup"
marker=$BASE/backup-2.marker
: > "$marker"
new_tivio backup || fail "./tivio backup after the update"
assert_no_legacy_containers "./tivio backup"
assert_gateway_running "./tivio backup"
assert_backup_with_fingerprint "$marker" "./tivio backup"
pass "./tivio backup after the update (old stack still running) succeeds, with a key fingerprint"

# 3. up (operations/updating.md)
new_tivio down || fail "./tivio down"
old_stack_up "up"
new_tivio up || fail "./tivio up after the update"
assert_no_legacy_containers "./tivio up"
assert_gateway_running "./tivio up"
pass "./tivio up after the update replaces Kong and Supavisor"
marker=$BASE/backup-3.marker
: > "$marker"
new_tivio backup || fail "./tivio backup on the updated stack"
assert_backup_with_fingerprint "$marker" "./tivio backup on the updated stack"
assert_gateway_running "./tivio backup on the updated stack"
new_tivio down || fail "./tivio down on the updated stack"
[ -z "$(project_services)" ] || fail "./tivio down left containers on the updated stack"
pass "backup and down on the updated stack"

echo "smoke-compose-upgrade: OK ($OLD_REF -> $(git rev-parse --short HEAD))"
