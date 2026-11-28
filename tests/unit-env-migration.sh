#!/bin/sh
# Unit test for ./tivio __migrate-env (NUVIO_* -> TIVIO_* settings migration).
# Runs without Docker.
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

echo "PASS: unit-env-migration"
