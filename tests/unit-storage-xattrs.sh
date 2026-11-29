#!/bin/sh
# Unit tests for scripts/lib/storage-xattrs.js (the extended attributes of the
# Storage files in backups): dump, a busybox tar round trip that loses them,
# apply, repair from storage.objects rows, and the refusals (links, paths
# outside the directory, unknown formats, other attribute namespaces). Runs
# in the pinned Storage image (STORAGE_IMAGE of versions.env, its Node and
# fs-xattr) on a scratch Docker volume, as Storage does. Needs docker.
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
STORAGE_IMAGE=$(sed -n 's/^STORAGE_IMAGE=//p' "$REPO/versions.env")
[ -n "$STORAGE_IMAGE" ] || { echo "STORAGE_IMAGE missing in versions.env" >&2; exit 1; }
VOLUME="tivio-unit-xattrs-$$"
docker volume create "$VOLUME" >/dev/null
trap 'docker volume rm -f "$VOLUME" >/dev/null 2>&1 || true' EXIT

# The script runs in the container; the test steps are a sh script there too,
# so that the paths stay inside the container (also with Git Bash on Windows).
script=$(cat "$REPO/scripts/lib/storage-xattrs.js")
MSYS_NO_PATHCONV=1 docker run --rm -i \
    --entrypoint sh \
    -e NODE_PATH=/app/node_modules \
    -e XATTRS_SCRIPT="$script" \
    -v "$VOLUME:/data" \
    "$STORAGE_IMAGE" <<'TEST'
set -eu
failures=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*" >&2; failures=$((failures + 1)); }
printf '%s\n' "$XATTRS_SCRIPT" > /tmp/storage-xattrs.js
x() { node /tmp/storage-xattrs.js "$@"; }
# getx FILE NAME: the attribute's value, empty when it is missing.
getx() {
    node -e 'const x = require("fs-xattr"); try { process.stdout.write(x.getSync(process.argv[1], process.argv[2]).toString()) } catch {}' "$1" "$2"
}
setx() {
    node -e 'require("fs-xattr").setSync(process.argv[1], process.argv[2], process.argv[3])' "$1" "$2" "$3"
}

S=/data/storage
mkdir -p "$S/stub/stub/avatars/a.png" "$S/stub/stub/uploads/dir/name with space.txt" "$S/stub/stub/plain"
printf 'png' > "$S/stub/stub/avatars/a.png/v1"
printf 'txt' > "$S/stub/stub/uploads/dir/name with space.txt/v2"
printf 'raw' > "$S/stub/stub/plain/noattr"
setx "$S/stub/stub/avatars/a.png/v1" user.supabase.content-type image/png
setx "$S/stub/stub/avatars/a.png/v1" user.supabase.cache-control "public, max-age=31536000, immutable"
setx "$S/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.content-type text/plain
setx "$S/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.cache-control no-cache
setx "$S/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.etag '"abc"'
ln -s ../avatars/a.png/v1 "$S/stub/stub/plain/link"

x dump "$S" > /tmp/dump.jsonl 2>/tmp/dump.err
[ "$(head -n 1 /tmp/dump.jsonl)" = '{"format":"tivio-storage-xattrs","version":1}' ] && pass "dump: header" || fail "dump: header: $(head -n 1 /tmp/dump.jsonl)"
[ "$(wc -l < /tmp/dump.jsonl | tr -d ' ')" = 3 ] && pass "dump: one line per file with attributes (not links, not files without)" || fail "dump: $(cat /tmp/dump.jsonl)"
grep -q 'OK  Storage metadata of 2 files saved' /tmp/dump.err && pass "dump: summary" || fail "dump: summary: $(cat /tmp/dump.err)"
grep -q '"path":"stub/stub/uploads/dir/name with space.txt/v2"' /tmp/dump.jsonl && pass "dump: relative paths" || fail "dump: paths"

# busybox tar (as in the backups) drops the attributes.
rm "$S/stub/stub/plain/link"
tar -czf /tmp/s.tar.gz -C "$S" .
mkdir -p /data/restored
tar -xzf /tmp/s.tar.gz -C /data/restored
R=/data/restored
[ -z "$(getx "$R/stub/stub/avatars/a.png/v1" user.supabase.content-type)" ] && pass "busybox tar drops the attributes (the bug)" || fail "busybox tar kept the attributes"

x apply "$R" < /tmp/dump.jsonl > /tmp/apply.out
grep -q 'OK  Storage metadata of 2 files restored' /tmp/apply.out && pass "apply: summary" || fail "apply: $(cat /tmp/apply.out)"
[ "$(getx "$R/stub/stub/avatars/a.png/v1" user.supabase.content-type)" = image/png ] && pass "apply: content-type" || fail "apply: content-type"
[ "$(getx "$R/stub/stub/avatars/a.png/v1" user.supabase.cache-control)" = "public, max-age=31536000, immutable" ] && pass "apply: cache-control" || fail "apply: cache-control"
[ "$(getx "$R/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.etag)" = '"abc"' ] && pass "apply: every user.* attribute" || fail "apply: etag"

# Refusals.
expect_fail() {
    name=$1; pattern=$2; shift 2
    if "$@" > /tmp/out 2> /tmp/err; then fail "$name: succeeded"
    elif grep -Fq -- "$pattern" /tmp/err; then pass "$name"
    else fail "$name: unexpected message: $(cat /tmp/err)"; fi
}
printf '{"format":"other","version":1}\n' > /tmp/bad
expect_fail "apply: unknown format" "unknown format" x apply "$R" < /tmp/bad
: > /tmp/bad
expect_fail "apply: empty input" "is empty" x apply "$R" < /tmp/bad
for bad_path in '../outside' '/etc/passwd' 'stub/../stub/avatars/a.png/v1' 'stub/stub/avatars/a.png' 'stub/stub/missing'; do
    printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"%s","xattrs":{"user.a":"eA=="}}\n' "$bad_path" > /tmp/bad
    expect_fail "apply: refuses path $bad_path" "names no regular file" x apply "$R" < /tmp/bad
done
mkdir -p "$R/linked"
ln -s /tmp "$R/linkdir"
printf 'x' > /tmp/target-file
printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"linkdir/target-file","xattrs":{"user.a":"eA=="}}\n' > /tmp/bad
expect_fail "apply: refuses a path through a directory link" "names no regular file" x apply "$R" < /tmp/bad
ln -s /tmp/target-file "$R/linkfile"
printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"linkfile","xattrs":{"user.a":"eA=="}}\n' > /tmp/bad
expect_fail "apply: refuses a file link" "names no regular file" x apply "$R" < /tmp/bad
[ -z "$(getx /tmp/target-file user.a)" ] && pass "apply: link targets stay unchanged" || fail "apply: wrote through a link"
rm -f "$R/linkdir" "$R/linkfile"
printf '{"format":"tivio-storage-xattrs","version":1}\n{"path":"stub/stub/plain/noattr","xattrs":{"trusted.a":"eA=="}}\n' > /tmp/bad
expect_fail "apply: refuses other namespaces" "invalid attribute" x apply "$R" < /tmp/bad
printf '{"format":"tivio-storage-xattrs","version":1}\nnot json\n' > /tmp/bad
expect_fail "apply: refuses broken lines" "not JSON" x apply "$R" < /tmp/bad

# repair: a restore without attributes (format-1 backup).
rm -rf /data/old && mkdir -p /data/old && tar -xzf /tmp/s.tar.gz -C /data/old
O=/data/old
cat > /tmp/objects.jsonl <<'ROWS'
{"bucket" : "avatars", "name" : "a.png", "version" : "v1", "mimetype" : "image/png", "cacheControl" : "max-age=3600"}
{"bucket" : "uploads", "name" : "dir/name with space.txt", "version" : "v2", "mimetype" : null, "cacheControl" : null}
{"bucket" : "uploads", "name" : "gone.txt", "version" : "v3", "mimetype" : "text/plain", "cacheControl" : null}
ROWS
setx "$O/stub/stub/avatars/a.png/v1" user.supabase.cache-control "kept"
x repair "$O" < /tmp/objects.jsonl > /tmp/repair.out
grep -q 'OK  Storage metadata checked for 3 objects, 2 files repaired (1 objects have no file)' /tmp/repair.out && pass "repair: summary" || fail "repair: $(cat /tmp/repair.out)"
[ "$(getx "$O/stub/stub/avatars/a.png/v1" user.supabase.content-type)" = image/png ] && pass "repair: content-type from metadata.mimetype" || fail "repair: content-type"
[ "$(getx "$O/stub/stub/avatars/a.png/v1" user.supabase.cache-control)" = kept ] && pass "repair: present attributes stay" || fail "repair: overwrote cache-control"
[ "$(getx "$O/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.content-type)" = application/octet-stream ] && pass "repair: default content-type" || fail "repair: default content-type"
[ "$(getx "$O/stub/stub/uploads/dir/name with space.txt/v2" user.supabase.cache-control)" = no-cache ] && pass "repair: default cache-control" || fail "repair: default cache-control"
x repair "$O" < /tmp/objects.jsonl > /tmp/repair.out
grep -q '0 files repaired' /tmp/repair.out && pass "repair: a second run changes nothing" || fail "repair: second run: $(cat /tmp/repair.out)"

if [ "$failures" -ne 0 ]; then
    echo "unit-storage-xattrs: $failures FAILED" >&2
    exit 1
fi
echo "unit-storage-xattrs: OK"
TEST
