#!/usr/bin/env bash
# Checks migration 16 (neutral avatars only) on an existing install: a
# throwaway database with migrations up to 15, the character avatars of the
# old catalog seed with their storage objects and profiles using them, then
# migration 16.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000015
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
MIGRATION="$ROOT/database/migrations/00000000000016_neutral_avatars.sql"
export MSYS_NO_PATHCONV=1

psql_admin() {
    docker exec -i "$TIVIO_TESTDB_NAME" psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
}
psql_app() {
    docker exec -i -e PGPASSWORD=test "$TIVIO_TESTDB_NAME" psql -v ON_ERROR_STOP=1 -h 127.0.0.1 -U tivio_app -d postgres "$@"
}
q() { psql_admin -Atc "$1"; }

fail() { echo "FAIL $*" >&2; exit 1; }
ok() { echo "OK   $*"; }
expect() {
    [ "$2" = "$3" ] || fail "$1: expected $2, got $3"
    ok "$1"
}

"$TESTDB" down
trap '"$TESTDB" down' EXIT
"$TESTDB" up >/dev/null

[ "$(q "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000016')")" = "f" ] \
    || fail "migration 16 already applied"

# The removed ids as migration 16 lists them, so this script names none.
removed=$(sed -n '/^INSERT INTO removed_avatars/,/;$/p' "$MIGRATION" | sed '1d; s/;$//')
[ -n "$removed" ] || fail "no removed avatars found in migration 16"

# The old seed: character rows and every image in the avatars bucket; the
# Storage API's guard against direct deletes (its migration 0055).
psql_admin -q >/dev/null <<SQL
CREATE TEMPORARY TABLE old_avatars (id text, storage_path text);
INSERT INTO old_avatars VALUES
$removed;
INSERT INTO public.avatar_catalog (id, display_name, storage_path, category, sort_order, is_active)
SELECT id, id, storage_path, 'tv', 1, true FROM old_avatars;
INSERT INTO storage.objects (bucket_id, name)
SELECT 'avatars', storage_path FROM public.avatar_catalog;
INSERT INTO storage.objects (bucket_id, name) VALUES ('covers', (SELECT min(storage_path) FROM old_avatars));

CREATE OR REPLACE FUNCTION storage.protect_delete() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
    IF COALESCE(current_setting('storage.allow_delete_query', true), 'false') != 'true' THEN
        RAISE EXCEPTION 'Direct deletion from storage tables is not allowed. Use the Storage API instead.'
            USING ERRCODE = '42501';
    END IF;
    RETURN NULL;
END;
\$\$;
CREATE TRIGGER protect_objects_delete BEFORE DELETE ON storage.objects
    FOR EACH STATEMENT EXECUTE FUNCTION storage.protect_delete();

INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'mig-a1@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name, avatar_id, avatar_url) VALUES
  -- A character avatar: falls back to the initials.
  ('00000000-0000-0000-0000-0000000000a1', 1, 1, 'Eins', (SELECT min(id) FROM old_avatars), NULL),
  -- A character avatar next to an own URL: the URL stays.
  ('00000000-0000-0000-0000-0000000000a1', 2, 2, 'Zwei', (SELECT max(id) FROM old_avatars), 'https://bilder.example/zwei.png'),
  -- A neutral avatar: unchanged.
  ('00000000-0000-0000-0000-0000000000a1', 3, 3, 'Drei', 'avatar_linear_man_green', NULL);
SQL

expect "old catalog seeded" 41 "$(q "select count(*) from public.avatar_catalog where is_active")"
expect "old images seeded" 41 "$(q "select count(*) from storage.objects where bucket_id = 'avatars'")"

psql_admin -q >/dev/null < "$MIGRATION"

expect "migration 16 recorded" t "$(q "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000016')")"
expect "catalog has the 7 linear avatars, all active" "7|7|7" \
    "$(q "select count(*), count(*) filter (where is_active), count(*) filter (where category = 'linear' and id like 'avatar_linear_%') from public.avatar_catalog")"
expect "storage keeps only the 7 linear images" "7|0" \
    "$(q "select count(*) filter (where name like 'avatar_linear_%'), count(*) filter (where name not like 'avatar_linear_%') from storage.objects where bucket_id = 'avatars'")"
expect "other buckets untouched" 1 "$(q "select count(*) from storage.objects where bucket_id = 'covers'")"
expect "profiles: character ids cleared, own URL and linear id kept" \
    "1||
2||https://bilder.example/zwei.png
3|avatar_linear_man_green|" \
    "$(q "select profile_index, coalesce(avatar_id, ''), coalesce(avatar_url, '') from public.profiles where user_id = '00000000-0000-0000-0000-0000000000a1' order by profile_index")"

# An app that still holds a removed id pushes it back: no foreign key error,
# the profile keeps its initials. Tivio's role writes the same way.
old_id=$(q "select min(id) from (values $removed) as r(id, p)")
psql_app -q >/dev/null -c "UPDATE public.profiles SET avatar_id = '$old_id' WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_index = 3"
expect "unknown id written later becomes NULL" "" \
    "$(q "select coalesce(avatar_id, '') from public.profiles where user_id = '00000000-0000-0000-0000-0000000000a1' and profile_index = 3")"
psql_app -q >/dev/null -c "UPDATE public.profiles SET avatar_id = 'avatar_linear_woman_pink' WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_index = 3"
expect "catalog id written later stays" avatar_linear_woman_pink \
    "$(q "select avatar_id from public.profiles where user_id = '00000000-0000-0000-0000-0000000000a1' and profile_index = 3")"

# Running it again changes nothing.
psql_admin -q >/dev/null < "$MIGRATION"
expect "rerun keeps 7 avatars" 7 "$(q "select count(*) from public.avatar_catalog")"

echo "OK   migration 16 removes the character avatars"
