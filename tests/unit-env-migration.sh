#!/bin/sh
# Unit test for ./tivio __migrate-env (NUVIO_* -> TIVIO_* settings migration).
# Runs without a Docker daemon (a stub docker is put first on PATH).
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-envmig.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# Never consult the host's Docker volumes.
TIVIO_NO_DOCKER_DETECT=1
export TIVIO_NO_DOCKER_DETECT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# new_case NAME: fresh directory with a copy of the launcher; cd into it.
new_case() {
    case_dir="$WORK/$1"
    mkdir -p "$case_dir"
    cp "$REPO/tivio" "$case_dir/tivio"
    chmod +x "$case_dir/tivio"
    cd "$case_dir"
}

migrate() {
    ./tivio __migrate-env 2>"$case_dir/stderr"
}

has_line() {
    grep -qxF -- "$1" .env || fail "$CASE: missing line: $1"
}

no_line() {
    ! grep -qxF -- "$1" .env || fail "$CASE: unexpected line: $1"
}

backups() {
    set -- .env.bak-*
    [ -e "$1" ] && echo "$#" || echo 0
}

# 1. Basic migration, old install, external proxy.
CASE=basic
new_case basic
printf 'NUVIO_PROXY_MODE=external\nNUVIO_PROXY_PORT=8088\nOTHER=1\n' > .env
migrate
has_line TIVIO_PROXY_MODE=external
has_line TIVIO_PROXY_PORT=8088
! grep -q '^NUVIO_' .env || fail "$CASE: NUVIO_ line left"
[ "$(backups)" -eq 1 ] || fail "$CASE: expected one .env.bak-* backup"
grep -q '^NUVIO_PROXY_MODE=external$' .env.bak-* || fail "$CASE: backup lacks original"
has_line TIVIO_VOLUME_PREFIX=nuvio
has_line TIVIO_PROXY_NETWORK=nuvio-proxy
grep -q 'Migrated 2 settings from NUVIO_\* to TIVIO_\* (backup: \.env\.bak-' "$case_dir/stderr" \
    || fail "$CASE: stderr message missing: $(cat "$case_dir/stderr")"

# 2. Idempotent second run.
cp .env "$case_dir/after-first"
migrate
cmp -s .env "$case_dir/after-first" || fail "$CASE: second run changed .env"
[ "$(backups)" -eq 1 ] || fail "$CASE: second run created a backup"
[ ! -s "$case_dir/stderr" ] || fail "$CASE: second run printed a message"

# 3. Bundled proxy: no network added; volume prefix still nuvio.
CASE=bundled
new_case bundled
printf 'NUVIO_PROXY_MODE=bundled\nNUVIO_DOMAIN=example.org\n' > .env
migrate
has_line TIVIO_VOLUME_PREFIX=nuvio
! grep -q '^TIVIO_PROXY_NETWORK=' .env || fail "$CASE: network added for bundled proxy"

# 3b. Explicit NUVIO_PROXY_NETWORK is carried over, not overridden.
CASE=network
new_case network
printf 'NUVIO_PROXY_MODE=external\nNUVIO_PROXY_NETWORK=custom-net\n' > .env
migrate
has_line TIVIO_PROXY_NETWORK=custom-net
[ "$(grep -c '^TIVIO_PROXY_NETWORK=' .env)" -eq 1 ] || fail "$CASE: network duplicated"

# 4. No NUVIO_ lines: byte-identical, no backup (even without trailing newline).
CASE=untouched
new_case untouched
printf '# comment\nTIVIO_PROXY_PORT=9000\nFOO=bar' > .env
cp .env "$case_dir/orig"
migrate
cmp -s .env "$case_dir/orig" || fail "$CASE: .env changed"
[ "$(backups)" -eq 0 ] || fail "$CASE: backup created"
[ ! -s "$case_dir/stderr" ] || fail "$CASE: message printed"

# 4b. No .env at all is a no-op.
CASE=noenv
new_case noenv
migrate
[ ! -e .env ] || fail "$CASE: .env created"

# 5. Both NUVIO_X and TIVIO_X present: TIVIO_X wins, NUVIO_X removed.
CASE=both
new_case both
printf 'NUVIO_PROXY_PORT=1111\nTIVIO_PROXY_PORT=2222\n' > .env
migrate
has_line TIVIO_PROXY_PORT=2222
no_line TIVIO_PROXY_PORT=1111
! grep -q '^NUVIO_' .env || fail "$CASE: NUVIO_ line left"
[ "$(grep -c '^TIVIO_PROXY_PORT=' .env)" -eq 1 ] || fail "$CASE: duplicate key"

# 6. Values with = and spaces, order and comments preserved.
CASE=values
new_case values
cat > .env <<'EOT'
# top comment
FIRST=1

NUVIO_CLOUD_URL=https://x.example/?a=b&c=d==
# middle comment
SECOND=two words here
NUVIO_DOMAIN=my host name
LAST=3
EOT
migrate
cat > "$case_dir/expected-head" <<'EOT'
# top comment
FIRST=1

TIVIO_CLOUD_URL=https://x.example/?a=b&c=d==
# middle comment
SECOND=two words here
TIVIO_DOMAIN=my host name
LAST=3
EOT
head -n 8 .env | cmp -s - "$case_dir/expected-head" || fail "$CASE: content/order not preserved"
has_line TIVIO_VOLUME_PREFIX=nuvio

# 7. A pre-set TIVIO_VOLUME_PREFIX is respected.
CASE=prefix
new_case prefix
printf 'NUVIO_PROXY_PORT=1\nTIVIO_VOLUME_PREFIX=custom\n' > .env
migrate
has_line TIVIO_VOLUME_PREFIX=custom
[ "$(grep -c '^TIVIO_VOLUME_PREFIX=' .env)" -eq 1 ] || fail "$CASE: prefix duplicated"

# 8. Fresh install (TIVIO_ only): nothing is added.
CASE=fresh
new_case fresh
printf 'TIVIO_VOLUME_PREFIX=tivio\nTIVIO_PROXY_MODE=external\n' > .env
cp .env "$case_dir/orig"
migrate
cmp -s .env "$case_dir/orig" || fail "$CASE: fresh .env changed"


# ---------------------------------------------------------------------------
# Tests with a stub `docker` first on PATH: it logs its arguments and prints
# scripted output (DOCKER_STUB_VOLUMES for `volume ls`, DOCKER_STUB_PS for
# `ps`, DOCKER_STUB_DOWN_EXIT for the exit code of `compose ... down`).
# No Docker daemon is needed.
# ---------------------------------------------------------------------------
STUB="$WORK/stub"
mkdir -p "$STUB"
cat > "$STUB/docker" <<'EOT'
#!/bin/sh
printf '%s\n' "$*" >> "${DOCKER_STUB_LOG:?}"
case "$1" in
    volume) printf '%s' "${DOCKER_STUB_VOLUMES:-}" ;;
    ps) printf '%s' "${DOCKER_STUB_PS:-}" ;;
    compose)
        case " $* " in
            *" down "*) exit "${DOCKER_STUB_DOWN_EXIT:-0}" ;;
        esac
        ;;
esac
exit 0
EOT
chmod +x "$STUB/docker"
DOCKER_STUB_LOG="$WORK/docker.log"
export DOCKER_STUB_LOG
reset_log() { : > "$DOCKER_STUB_LOG"; }

# mode_of FILE: octal permission bits, or nothing if stat cannot tell.
mode_of() {
    stat -c '%a' "$1" 2>/dev/null || stat -f '%Lp' "$1" 2>/dev/null || true
}

# 9. Permissions: .env and the .env.bak-* backup are 600 after migration.
CASE=modes
new_case modes
probe="$case_dir/probe"
: > "$probe"
chmod 644 "$probe"
chmod 600 "$probe"
if [ "$(mode_of "$probe")" = "600" ]; then
    printf 'NUVIO_PROXY_PORT=1\n' > .env
    chmod 644 .env
    migrate
    [ "$(mode_of .env)" = "600" ] || fail "$CASE: .env mode is $(mode_of .env), expected 600"
    set -- .env.bak-*
    [ "$(mode_of "$1")" = "600" ] || fail "$CASE: backup mode is $(mode_of "$1"), expected 600"
    echo "OK  .env and .env.bak-* have mode 600"
else
    echo "SKIP: .env/.env.bak-* mode check (stat cannot report POSIX modes here)"
fi

# 10. ./nuvio forwards arguments and exit code to ./tivio and prints a hint.
CASE=forwarder
new_case forwarder
cp "$REPO/nuvio" nuvio
chmod +x nuvio
reset_log
# Unknown command: usage on stderr, exit 1, same as ./tivio.
status=0
PATH="$STUB:$PATH" ./tivio no-such-command >tivio.out 2>tivio.err || status=$?
nuvio_status=0
PATH="$STUB:$PATH" ./nuvio no-such-command >nuvio.out 2>nuvio.err || nuvio_status=$?
[ "$status" -eq 1 ] || fail "$CASE: ./tivio no-such-command exited $status, expected 1"
[ "$nuvio_status" -eq "$status" ] || fail "$CASE: ./nuvio exit code $nuvio_status differs from ./tivio $status"
cmp -s tivio.out nuvio.out || fail "$CASE: stdout differs between ./nuvio and ./tivio"
grep -qx './nuvio is deprecated, use ./tivio' nuvio.err || fail "$CASE: deprecation hint missing on stderr: $(cat nuvio.err)"
[ ! -s nuvio.out ] || fail "$CASE: ./nuvio wrote to stdout"
! grep -q 'deprecated' tivio.err || fail "$CASE: ./tivio printed the deprecation hint"
# A distinct non-zero exit code from a real subcommand is passed through.
reset_log
nuvio_status=0
DOCKER_STUB_PS=abc123 DOCKER_STUB_DOWN_EXIT=7 PATH="$STUB:$PATH" ./nuvio __retire-legacy >/dev/null 2>nuvio.err || nuvio_status=$?
[ "$nuvio_status" -eq 7 ] || fail "$CASE: exit code 7 not passed through (got $nuvio_status)"
grep -qx 'compose -p nuvio down --remove-orphans' "$DOCKER_STUB_LOG" || fail "$CASE: subcommand not forwarded: $(cat "$DOCKER_STUB_LOG")"
# Success: exit 0 and the output matches ./tivio.
nuvio_status=0
PATH="$STUB:$PATH" ./nuvio help >nuvio.out 2>nuvio.err || nuvio_status=$?
[ "$nuvio_status" -eq 0 ] || fail "$CASE: ./nuvio help exited $nuvio_status"
PATH="$STUB:$PATH" ./tivio help >tivio.out 2>/dev/null
cmp -s tivio.out nuvio.out || fail "$CASE: ./nuvio help output differs from ./tivio help"
grep -q 'deprecated' nuvio.err || fail "$CASE: hint missing on ./nuvio help"
echo "OK  ./nuvio forwards arguments and exit code, hint on stderr"

# 11. Docker detection (TIVIO_NO_DOCKER_DETECT unset): an .env without NUVIO_*
# lines and without TIVIO_VOLUME_PREFIX is an old install if the volume exists.
detect() { (unset TIVIO_NO_DOCKER_DETECT; PATH="$STUB:$PATH" ./tivio __migrate-env 2>"$case_dir/stderr"); }

CASE=detect-found
new_case detect-found
printf 'TIVIO_PROXY_PORT=9000\nFOO=bar\n' > .env
reset_log
DOCKER_STUB_VOLUMES='other_volume
nuvio_storage-data
nuvio_db-config
' detect
has_line TIVIO_VOLUME_PREFIX=nuvio
has_line TIVIO_PROXY_PORT=9000
has_line FOO=bar
[ "$(backups)" -eq 1 ] || fail "$CASE: expected one backup"
grep -qx 'volume ls -q' "$DOCKER_STUB_LOG" || fail "$CASE: docker volume ls -q not called: $(cat "$DOCKER_STUB_LOG")"
grep -q 'Found existing nuvio_\* Docker volumes' "$case_dir/stderr" || fail "$CASE: message missing: $(cat "$case_dir/stderr")"

CASE=detect-none
new_case detect-none
printf 'TIVIO_PROXY_PORT=9000\n' > .env
cp .env "$case_dir/orig"
reset_log
DOCKER_STUB_VOLUMES='' detect
cmp -s .env "$case_dir/orig" || fail "$CASE: .env changed although no nuvio volume exists"
[ "$(backups)" -eq 0 ] || fail "$CASE: backup created"
grep -qx 'volume ls -q' "$DOCKER_STUB_LOG" || fail "$CASE: docker was not consulted"

CASE=detect-other-volumes
new_case detect-other-volumes
printf 'FOO=bar\n' > .env
cp .env "$case_dir/orig"
DOCKER_STUB_VOLUMES='tivio_storage-data
nuvio_storage-data-old
' detect
cmp -s .env "$case_dir/orig" || fail "$CASE: .env changed for non-matching volume names"

CASE=detect-prefix-set
new_case detect-prefix-set
printf 'TIVIO_VOLUME_PREFIX=custom\n' > .env
cp .env "$case_dir/orig"
DOCKER_STUB_VOLUMES='nuvio_storage-data
' detect
cmp -s .env "$case_dir/orig" || fail "$CASE: an explicit TIVIO_VOLUME_PREFIX was overridden"

CASE=detect-disabled
new_case detect-disabled
printf 'FOO=bar\n' > .env
cp .env "$case_dir/orig"
reset_log
DOCKER_STUB_VOLUMES='nuvio_storage-data
' PATH="$STUB:$PATH" ./tivio __migrate-env 2>/dev/null
cmp -s .env "$case_dir/orig" || fail "$CASE: TIVIO_NO_DOCKER_DETECT=1 did not disable detection"
[ ! -s "$DOCKER_STUB_LOG" ] || fail "$CASE: docker was called although detection is disabled"
echo "OK  Docker-volume detection"

# 12. retire_legacy_project.
CASE=retire-present
new_case retire-present
reset_log
out=$(DOCKER_STUB_PS='abc123
def456
' PATH="$STUB:$PATH" ./tivio __retire-legacy) || fail "$CASE: exited non-zero"
grep -qx 'ps -aq --filter label=com.docker.compose.project=nuvio' "$DOCKER_STUB_LOG" \
    || fail "$CASE: legacy containers not looked up by project label: $(cat "$DOCKER_STUB_LOG")"
down_calls=$(grep -c '^compose .*down' "$DOCKER_STUB_LOG" || true)
[ "$down_calls" -eq 1 ] || fail "$CASE: expected one down call, got $down_calls"
grep -qx 'compose -p nuvio down --remove-orphans' "$DOCKER_STUB_LOG" || fail "$CASE: wrong down call: $(cat "$DOCKER_STUB_LOG")"
for arg in $(grep '^compose .*down' "$DOCKER_STUB_LOG"); do
    case "$arg" in
        -v|--volumes|-v*) fail "$CASE: down was called with a volume flag ($arg)" ;;
    esac
done
! grep -q 'volume rm\|volume prune\|system prune' "$DOCKER_STUB_LOG" || fail "$CASE: volumes touched"
printf '%s' "$out" | grep -q 'Removing the containers of the former project' || fail "$CASE: no announcement"

CASE=retire-absent
new_case retire-absent
reset_log
# set -e is active in ./tivio: an empty result must not abort.
DOCKER_STUB_PS='' PATH="$STUB:$PATH" ./tivio __retire-legacy >/dev/null || fail "$CASE: failed with no legacy containers"
! grep -q 'down' "$DOCKER_STUB_LOG" || fail "$CASE: down was called: $(cat "$DOCKER_STUB_LOG")"
grep -q '^ps ' "$DOCKER_STUB_LOG" || fail "$CASE: docker ps not consulted"
echo "OK  retire_legacy_project"

echo "PASS: unit-env-migration"
