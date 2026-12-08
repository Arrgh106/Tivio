#!/usr/bin/env bash
# Checks the tivio schema (migrations 12-41) against one database:
#  - with TIVIO_AIO_CONTAINER and TIVIO_ENV_FILE (tests/lib/target.sh): the
#    database of that All-in-One container (tests/smoke-aio.sh);
#  - else psql with $TEST_DATABASE_ADMIN_URL when both exist;
#  - else psql inside the tivio-testdb container
#    (services/tivio/scripts/test-db.sh up).
# Both TIVIO_AIO_CONTAINER and TEST_DATABASE_ADMIN_URL set is refused, so a
# run can never check another database than the one it names. The behaviour
# checks run in rolled-back transactions.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

if [ -n "${TIVIO_AIO_CONTAINER:-}" ] && [ -n "${TEST_DATABASE_ADMIN_URL:-}" ]; then
    echo "FAIL both TIVIO_AIO_CONTAINER and TEST_DATABASE_ADMIN_URL are set; set only the database to check" >&2
    exit 1
fi

psql_admin() {
    if [ -n "${TIVIO_AIO_CONTAINER:-}" ]; then
        "$ROOT/tests/lib/aio-exec" db psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
    elif [ -n "${TEST_DATABASE_ADMIN_URL:-}" ] && command -v psql >/dev/null 2>&1; then
        psql -v ON_ERROR_STOP=1 "$TEST_DATABASE_ADMIN_URL" "$@"
    else
        docker exec -i tivio-testdb psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
    fi
}

fail() { echo "FAIL $*" >&2; exit 1; }
ok() { echo "OK   $*"; }

# 1. All six tables exist; the offers of migration 12 are gone (migration 14),
#    the admin flag too (migration 19, Root account).
count=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name in ('accounts_meta','sources','source_accesses','profile_sources','profile_addon_keys','audit_log')")
[ "$count" = "6" ] || fail "expected 6 tables in schema tivio, got $count"
offers=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name in ('source_offers','instance_admins')")
[ "$offers" = "0" ] || fail "tivio.source_offers or tivio.instance_admins still exists"
credential=$(psql_admin -Atc "select count(*) from information_schema.columns where table_schema = 'tivio' and table_name = 'profile_sources' and column_name = 'credential_enc'")
[ "$credential" = "0" ] || fail "tivio.profile_sources.credential_enc still exists"
ok "6 tables in schema tivio, no offers, no admin flag, no per-profile credential"

# 1b. Root account and sessions (migration 19) in tivio_private.
root_tables=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio_private' and table_name in ('root_account','root_sessions')")
[ "$root_tables" = "2" ] || fail "expected tivio_private.root_account and root_sessions, got $root_tables"
ok "Root account tables in tivio_private"

# 2. tivio is not exposed through PostgREST.
if grep -E '^PGRST_DB_SCHEMAS=' "$ROOT/aio/defaults.env" | grep -qwE 'tivio|tivio_rls'; then
    fail "tivio or tivio_rls is listed in PGRST_DB_SCHEMAS"
fi
ok "tivio and tivio_rls not in PGRST_DB_SCHEMAS"

# 2b. Root account: at most one row, a user name without '@'; tivio_app reads
#     and writes the two Root tables but nothing else in tivio_private.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DELETE FROM tivio_private.root_account;
INSERT INTO tivio_private.root_account (username, password_hash) VALUES ('root', 'h');
DO $$
BEGIN
  BEGIN
    INSERT INTO tivio_private.root_account (username, password_hash) VALUES ('zweiter', 'h');
    RAISE EXCEPTION 'FAIL a second Root account was accepted';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio_private.root_account (id, username, password_hash) VALUES (false, 'zweiter', 'h');
    RAISE EXCEPTION 'FAIL a Root account with id false was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    UPDATE tivio_private.root_account SET username = 'root@example.test';
    RAISE EXCEPTION 'FAIL a Root user name with @ was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;
SET LOCAL ROLE tivio_app;
UPDATE tivio_private.root_account SET password_hash = 'h2', password_changed_at = now();
INSERT INTO tivio_private.root_sessions (token_hash, expires_at) VALUES ('', now() + interval '1 hour');
DELETE FROM tivio_private.root_sessions;
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio_private.root_account WHERE password_hash = 'h2') <> 1 THEN
    RAISE EXCEPTION 'FAIL tivio_app could not change the Root account';
  END IF;
  BEGIN
    PERFORM count(*) FROM tivio_private.instance_settings;
    RAISE EXCEPTION 'FAIL tivio_app can read tivio_private.instance_settings';
  EXCEPTION WHEN insufficient_privilege THEN NULL;
  END;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "Root account is a singleton without '@', tivio_app limited to the Root tables"

# 3-6. Behaviour checks inside one rolled-back transaction.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'tivio-a@example.test'),
  ('00000000-0000-0000-0000-0000000000a2', 'tivio-b@example.test');
INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url)
  VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 'jellyfin', 'S', 'https://x.test');
-- A source of Root (no owning account) is always accepted.
INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url, status)
  VALUES ('00000000-0000-0000-0000-0000000000b9', NULL, 'plex', 'R', 'https://r.test', 'accepted');
DO $$
BEGIN
  BEGIN
    INSERT INTO tivio.sources (owner_user_id, type, name, public_url, status)
      VALUES (NULL, 'plex', 'R2', 'https://r2.test', 'private');
    RAISE EXCEPTION 'FAIL a source of Root that is not accepted was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;
-- One access granted to the owner, one granted to account a2.
INSERT INTO tivio.source_accesses (id, source_id, label, credential_enc, granted_to) VALUES
  ('00000000-0000-0000-0000-0000000000d1', '00000000-0000-0000-0000-0000000000b1', 'eigen', '\x00',
   '00000000-0000-0000-0000-0000000000a1'),
  ('00000000-0000-0000-0000-0000000000d2', '00000000-0000-0000-0000-0000000000b1', 'gast', '\x00',
   '00000000-0000-0000-0000-0000000000a2');

-- An assignment needs an access granted to the profile's account.
DO $$
BEGIN
  BEGIN
    INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id)
      VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 2,
              '00000000-0000-0000-0000-0000000000d2');
    RAISE EXCEPTION 'FAIL an access granted to another account was accepted';
  EXCEPTION WHEN foreign_key_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.profile_sources (source_id, user_id, profile_index)
      VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 2);
    RAISE EXCEPTION 'FAIL an assignment without access was accepted';
  EXCEPTION WHEN not_null_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.source_accesses (source_id, label, credential_enc)
      VALUES ('00000000-0000-0000-0000-0000000000b1', 'gast', '\x00');
    RAISE EXCEPTION 'FAIL a duplicate access label was accepted';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
END $$;

-- profile_index 7 must fail the CHECK.
DO $$
BEGIN
  BEGIN
    INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id)
      VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 7,
              '00000000-0000-0000-0000-0000000000d1');
    RAISE EXCEPTION 'FAIL profile_index 7 was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;

-- Rows for profiles 3 and 4, and keys.
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id) VALUES
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 3,
   '00000000-0000-0000-0000-0000000000d1'),
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 4,
   '00000000-0000-0000-0000-0000000000d1');
INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 3, 'h3'),
  ('00000000-0000-0000-0000-0000000000a1', 4, 'h4');

-- tivio_app can read and write public.profiles and public.addons despite RLS.
SET LOCAL ROLE tivio_app;
SELECT count(*) FROM public.profiles;
INSERT INTO public.profiles (user_id, profile_index, profile_id, name) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 3, 3, 'P3'),
  ('00000000-0000-0000-0000-0000000000a1', 4, 4, 'P4');
UPDATE public.profiles SET name = 'P3b'
  WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_index = 3;
INSERT INTO public.addons (user_id, profile_id, url, name)
  VALUES ('00000000-0000-0000-0000-0000000000a1', 3, 'https://x.test/manifest.json', 'A');
SELECT count(*) FROM public.addons;
UPDATE public.addons SET name = 'B' WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_id = 3 AND url = 'https://x.test/manifest.json';
DO $$
BEGIN
  IF (SELECT name FROM public.profiles WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_index = 3) <> 'P3b'
     OR (SELECT count(*) FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_id = 3 AND url = 'https://x.test/manifest.json' AND name = 'B') <> 1 THEN
    RAISE EXCEPTION 'FAIL tivio_app writes on profiles/addons had no effect';
  END IF;
END $$;
DELETE FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_id = 3 AND url = 'https://x.test/manifest.json';

-- Not allowed to call the SECURITY DEFINER cleanup function directly.
DO $$
BEGIN
  BEGIN
    PERFORM public.delete_profile_scoped_data('00000000-0000-0000-0000-0000000000a1', 3);
    RAISE EXCEPTION 'FAIL tivio_app can execute delete_profile_scoped_data';
  EXCEPTION WHEN insufficient_privilege THEN NULL;
  END;
END $$;

-- Deleting the profile row removes profile 3's tivio data (via the existing
-- profile delete trigger) and leaves profile 4.
DELETE FROM public.profiles
  WHERE user_id = '00000000-0000-0000-0000-0000000000a1' AND profile_index = 3;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio.profile_sources WHERE profile_index = 3) <> 0
     OR (SELECT count(*) FROM tivio.profile_addon_keys WHERE profile_index = 3) <> 0 THEN
    RAISE EXCEPTION 'FAIL profile 3 rows survived the profile delete';
  END IF;
  IF (SELECT count(*) FROM tivio.profile_sources WHERE profile_index = 4) <> 1
     OR (SELECT count(*) FROM tivio.profile_addon_keys WHERE profile_index = 4) <> 1 THEN
    RAISE EXCEPTION 'FAIL profile 4 rows were removed by the profile 3 delete';
  END IF;
END $$;

-- No rights outside the allowed set.
SET LOCAL ROLE tivio_app;
DO $$
BEGIN
  BEGIN
    PERFORM count(*) FROM public.watch_progress;
    RAISE EXCEPTION 'FAIL tivio_app can read public.watch_progress';
  EXCEPTION WHEN insufficient_privilege THEN NULL;
  END;
END $$;
RESET ROLE;

-- Deleting a user cascades to all of their tivio rows.
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id)
  VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 1,
          '00000000-0000-0000-0000-0000000000d1');
INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash)
  VALUES ('00000000-0000-0000-0000-0000000000a1', 1, 'h1');
DELETE FROM auth.users WHERE id = '00000000-0000-0000-0000-0000000000a1';
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio.sources WHERE owner_user_id IS NOT NULL) <> 0
     OR (SELECT count(*) FROM tivio.source_accesses) <> 0
     OR (SELECT count(*) FROM tivio.profile_sources) <> 0
     OR (SELECT count(*) FROM tivio.profile_addon_keys) <> 0 THEN
    RAISE EXCEPTION 'FAIL deleting auth.users did not cascade';
  END IF;
  IF (SELECT count(*) FROM tivio.sources WHERE id = '00000000-0000-0000-0000-0000000000b9') <> 1 THEN
    RAISE EXCEPTION 'FAIL deleting an account removed a source of Root';
  END IF;
END $$;
ROLLBACK;
SQL
ok "profile_index CHECK, profile deletion, tivio_app rights, user cascade, Root sources"

# 7. Managed add-on rows survive the app's sync_push_addons (migration 13).
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 'tivio-c@example.test');
INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order, managed_by) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 2, 'https://m/manifest.json', 'Managed', true, 0, 'tivio');
INSERT INTO public.addons (user_id, profile_id, url, name) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 2, 'https://old/manifest.json', 'Old');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000c1', true);
SET LOCAL ROLE authenticated;

-- A push without the managed URL keeps the managed row; unmanaged rows not in the push go.
SELECT public.sync_push_addons('[{"url":"https://a/manifest.json","name":"A"}]'::jsonb, 2);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://m/manifest.json' AND managed_by = 'tivio') <> 1 THEN
    RAISE EXCEPTION 'FAIL managed add-on row was deleted by sync_push_addons';
  END IF;
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://a/manifest.json') <> 1 THEN
    RAISE EXCEPTION 'FAIL pushed add-on was not inserted';
  END IF;
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://old/manifest.json') <> 0 THEN
    RAISE EXCEPTION 'FAIL unmanaged add-on not in the push survived';
  END IF;
END $$;

-- A push naming the managed URL changes nothing of the managed row (migration 21).
SELECT public.sync_push_addons('[{"url":"https://m/manifest.json","name":"x","enabled":false,"sort_order":9}]'::jsonb, 2);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://m/manifest.json'
        AND enabled = true AND sort_order = 0 AND name = 'Managed' AND managed_by = 'tivio') <> 1 THEN
    RAISE EXCEPTION 'FAIL managed add-on row followed the app push';
  END IF;
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://a/manifest.json') <> 0 THEN
    RAISE EXCEPTION 'FAIL unmanaged add-on not in the push survived the second push';
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "managed add-on rows protected from sync_push_addons"

# 8. Tivio-Addon fest an erster Stelle (migration 21): the managed row is
#    always enabled at sort_order 0, the other rows of the profile follow
#    from 1 without gaps, whatever the app pushes.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000c2', 'tivio-c2@example.test');
INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order, managed_by) VALUES
  ('00000000-0000-0000-0000-0000000000c2', 2, 'https://m/manifest.json', 'Managed', true, 1, 'tivio'),
  ('00000000-0000-0000-0000-0000000000c2', 2, 'https://cat/manifest.json', 'Cat', true, 0, NULL),
  ('00000000-0000-0000-0000-0000000000c2', 2, 'https://subs/manifest.json', 'Subs', true, 2, NULL);

CREATE FUNCTION pg_temp.expect_order(p_m integer, p_cat integer, p_subs integer, p_step text) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF (SELECT count(*) FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-0000000000c2' AND profile_id = 2
         AND url = 'https://m/manifest.json' AND managed_by = 'tivio'
         AND enabled = true AND sort_order = p_m AND name = 'Managed') <> 1
     OR (SELECT sort_order FROM public.addons
          WHERE user_id = '00000000-0000-0000-0000-0000000000c2' AND profile_id = 2
            AND url = 'https://cat/manifest.json') IS DISTINCT FROM p_cat
     OR (SELECT sort_order FROM public.addons
          WHERE user_id = '00000000-0000-0000-0000-0000000000c2' AND profile_id = 2
            AND url = 'https://subs/manifest.json') IS DISTINCT FROM p_subs THEN
    RAISE EXCEPTION 'FAIL %: expected managed %/true, cat %, subs %', p_step, p_m, p_cat, p_subs;
  END IF;
END $$;

CREATE FUNCTION pg_temp.audit_rows() RETURNS integer
LANGUAGE sql AS $$
  SELECT count(*)::integer FROM public.sync_push_audit_logs
   WHERE user_id = '00000000-0000-0000-0000-0000000000c2'
$$;

-- Existing data with the managed row behind another one.
SELECT tivio.order_profile_addons('00000000-0000-0000-0000-0000000000c2', 2);
SELECT pg_temp.expect_order(0, 1, 2, 'order_profile_addons');

-- The app sends the managed row second and switched off, with another name.
SELECT set_config('tivio.audit_before', pg_temp.audit_rows()::text, true);
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000c2', true);
SET LOCAL ROLE authenticated;
SELECT public.sync_push_addons('[{"url":"https://cat/manifest.json","name":"Katalog","sort_order":0},
  {"url":"https://m/manifest.json","name":"x","enabled":false,"sort_order":1},
  {"url":"https://subs/manifest.json","name":"Subs","sort_order":2}]'::jsonb, 2);
RESET ROLE;
SELECT pg_temp.expect_order(0, 1, 2, 'first push with the managed row second');
DO $$
BEGIN
  IF pg_temp.audit_rows() <= current_setting('tivio.audit_before')::integer THEN
    RAISE EXCEPTION 'FAIL the first push changed a name but wrote no audit row';
  END IF;
  PERFORM set_config('tivio.audit_before', pg_temp.audit_rows()::text, true);
END $$;

-- The same push again is an identical retry: no audit row.
SET LOCAL ROLE authenticated;
SELECT public.sync_push_addons('[{"url":"https://cat/manifest.json","name":"Katalog","sort_order":0},
  {"url":"https://m/manifest.json","name":"x","enabled":false,"sort_order":1},
  {"url":"https://subs/manifest.json","name":"Subs","sort_order":2}]'::jsonb, 2);
RESET ROLE;
SELECT pg_temp.expect_order(0, 1, 2, 'repeated push');
DO $$
BEGIN
  IF pg_temp.audit_rows() <> current_setting('tivio.audit_before')::integer THEN
    RAISE EXCEPTION 'FAIL the repeated identical push wrote an audit row';
  END IF;
END $$;

-- A push without the managed row; equal sort_order keeps the array order.
SET LOCAL ROLE authenticated;
SELECT public.sync_push_addons('[{"url":"https://subs/manifest.json","name":"Subs","sort_order":0},
  {"url":"https://cat/manifest.json","name":"Katalog","sort_order":0}]'::jsonb, 2);
RESET ROLE;
SELECT pg_temp.expect_order(0, 2, 1, 'push without the managed row');
ROLLBACK;
SQL
ok "Tivio-Addon fest an erster Stelle"

# 9. TMDB-Schlüssel des Profils (migration 22, since migration 27
#    tivio.profile_tmdb_keys): the profile's own key and the one of profile 1,
#    each NULL without one; a blank key (spaces, tabs, line breaks) counts as
#    none. Only tivio_app may call the function; the old
#    tivio.profile_tmdb_key is gone.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 'tivio-d2@example.test');
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 1, 'tmdb', '{"api_key":"k1"}');
CREATE FUNCTION pg_temp.keys3() RETURNS text LANGUAGE sql AS $$
  SELECT coalesce(own, '-') || '|' || coalesce(primary_key, '-')
    FROM tivio.profile_tmdb_keys('00000000-0000-0000-0000-0000000000d2', 3);
$$;
DO $$
BEGIN
  IF to_regprocedure('tivio.profile_tmdb_key(uuid,integer)') IS NOT NULL THEN
    RAISE EXCEPTION 'FAIL tivio.profile_tmdb_key still exists';
  END IF;
  IF pg_temp.keys3() IS DISTINCT FROM '-|k1' THEN
    RAISE EXCEPTION 'FAIL profile 3 without a key: %', pg_temp.keys3();
  END IF;
  IF (SELECT own || '|' || primary_key
        FROM tivio.profile_tmdb_keys('00000000-0000-0000-0000-0000000000d2', 1)) IS DISTINCT FROM 'k1|k1' THEN
    RAISE EXCEPTION 'FAIL profile 1 does not get its own key as both';
  END IF;
END $$;
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 3, 'tmdb', '{"api_key":"k3"}');
DO $$
BEGIN
  IF pg_temp.keys3() IS DISTINCT FROM 'k3|k1' THEN
    RAISE EXCEPTION 'FAIL profile 3 does not get its own key: %', pg_temp.keys3();
  END IF;
END $$;
UPDATE public.provider_credentials SET credential_json = '{"api_key":"  "}'
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF pg_temp.keys3() IS DISTINCT FROM '-|k1' THEN
    RAISE EXCEPTION 'FAIL a blank key in profile 3 counts as a key: %', pg_temp.keys3();
  END IF;
END $$;
UPDATE public.provider_credentials
   SET credential_json = jsonb_build_object('api_key', E'\t\n \r')
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF pg_temp.keys3() IS DISTINCT FROM '-|k1' THEN
    RAISE EXCEPTION 'FAIL a key of tabs and line breaks in profile 3 counts as a key: %', pg_temp.keys3();
  END IF;
END $$;
UPDATE public.provider_credentials
   SET credential_json = jsonb_build_object('api_key', E'\tk3\n')
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF pg_temp.keys3() IS DISTINCT FROM 'k3|k1' THEN
    RAISE EXCEPTION 'FAIL a key between a tab and a line break is not trimmed: %', pg_temp.keys3();
  END IF;
END $$;
DELETE FROM public.provider_credentials WHERE user_id = '00000000-0000-0000-0000-0000000000d2';
DO $$
BEGIN
  IF pg_temp.keys3() IS DISTINCT FROM '-|-' THEN
    RAISE EXCEPTION 'FAIL an account without TMDB rows gets a key: %', pg_temp.keys3();
  END IF;
  IF (SELECT count(*) FROM tivio.profile_tmdb_keys('00000000-0000-0000-0000-0000000000d2', 3)) <> 1 THEN
    RAISE EXCEPTION 'FAIL profile_tmdb_keys does not return exactly one row';
  END IF;
  IF has_function_privilege('authenticated', 'tivio.profile_tmdb_keys(uuid,integer)', 'EXECUTE')
     OR has_function_privilege('anon', 'tivio.profile_tmdb_keys(uuid,integer)', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL authenticated or anon may call tivio.profile_tmdb_keys';
  END IF;
  IF NOT has_function_privilege('tivio_app', 'tivio.profile_tmdb_keys(uuid,integer)', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL tivio_app may not call tivio.profile_tmdb_keys';
  END IF;
END $$;
ROLLBACK;
SQL
ok "TMDB-Schlüssel des Profils"

# 10. Tivio-Clients auf der Geräteseite (migration 23): register_current_session
#     (through register_current_device) accepts 'Tivio Web' and 'Tivio TV'
#     (migration 37: only the four Tivio names), refuses other names, and list_my_sessions lists the Tivio rows.
#     Tivio's browser id (installation 'tivio-web-<id>'): a new login of the
#     same browser takes over its row and ends the older GoTrue session; a
#     second browser gets a row of its own.
#     The test database stands in for GoTrue's auth.sessions with only an id
#     and has no auth.jwt(): both are completed inside the rolled-back
#     transaction (no-ops against a real GoTrue schema).
psql_admin -q >/dev/null <<'SQL'
BEGIN;
ALTER TABLE auth.sessions
  ADD COLUMN IF NOT EXISTS user_id uuid,
  ADD COLUMN IF NOT EXISTS created_at timestamptz DEFAULT now(),
  ADD COLUMN IF NOT EXISTS updated_at timestamptz DEFAULT now(),
  ADD COLUMN IF NOT EXISTS refreshed_at timestamp,
  ADD COLUMN IF NOT EXISTS not_after timestamptz,
  ADD COLUMN IF NOT EXISTS user_agent text;
DO $$
BEGIN
  IF to_regprocedure('auth.jwt()') IS NULL THEN
    CREATE FUNCTION auth.jwt() RETURNS jsonb LANGUAGE sql STABLE
      AS $f$ select nullif(current_setting('request.jwt.claims', true), '')::jsonb $f$;
    GRANT EXECUTE ON FUNCTION auth.jwt() TO PUBLIC;
  END IF;
END $$;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000e2', 'tivio-e2@example.test');
INSERT INTO auth.sessions (id, user_id) VALUES
  ('00000000-0000-0000-0000-0000000000f1', '00000000-0000-0000-0000-0000000000e2'),
  ('00000000-0000-0000-0000-0000000000f2', '00000000-0000-0000-0000-0000000000e2'),
  ('00000000-0000-0000-0000-0000000000f3', '00000000-0000-0000-0000-0000000000e2'),
  ('00000000-0000-0000-0000-0000000000f4', '00000000-0000-0000-0000-0000000000e2'),
  ('00000000-0000-0000-0000-0000000000f5', '00000000-0000-0000-0000-0000000000e2'),
  ('00000000-0000-0000-0000-0000000000f6', '00000000-0000-0000-0000-0000000000e2');

-- Each call below runs with the claims of a GoTrue access token of one session.
SET LOCAL ROLE authenticated;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f1"}', true);
SELECT public.register_current_session('Tivio Web', '0.1.0', 'Windows', 'Edge');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f2"}', true);
SELECT public.register_current_session('Tivio TV', '1.0', 'tvOS 26.1', 'Wohnzimmer');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f3"}', true);
DO $$
BEGIN
  BEGIN
    PERFORM public.register_current_session('Fremder Client', '1', 'Linux', 'x');
    RAISE EXCEPTION 'FAIL register_current_session accepted a foreign client name';
  EXCEPTION WHEN invalid_parameter_value THEN
    NULL;
  END;
END $$;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f1"}', true);
DO $$
DECLARE
  listed text;
BEGIN
  SELECT string_agg(client_name || '|' || coalesce(device_name, '') || '|' || platform
                    || '|' || is_current::text, ',' ORDER BY client_name)
    INTO listed FROM public.list_my_sessions();
  IF listed IS DISTINCT FROM 'Tivio TV|Wohnzimmer|tvOS 26.1|false,Tivio Web|Edge|Windows|true' THEN
    RAISE EXCEPTION 'FAIL list_my_sessions lists %', listed;
  END IF;
END $$;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f4"}', true);
SELECT public.register_current_device('tivio-web-Browser1aaaaaaaaaaaaaa', 'Tivio Web', '0.1.0', 'Windows', 'Firefox');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f5"}', true);
SELECT public.register_current_device('tivio-web-Browser1aaaaaaaaaaaaaa', 'Tivio Web', '0.1.0', 'Windows', 'Firefox');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000e2', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-0000000000e2","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000000f6"}', true);
SELECT public.register_current_device('tivio-web-Browser2bbbbbbbbbbbbbb', 'Tivio Web', '0.1.0', 'macOS', 'Safari');
RESET ROLE;
DO $$
BEGIN
  IF (SELECT count(*) FROM public.user_session_devices
       WHERE user_id = '00000000-0000-0000-0000-0000000000e2'
         AND installation_id NOT LIKE 'tivio-web-%') <> 2 THEN
    RAISE EXCEPTION 'FAIL the foreign client left a row in user_session_devices';
  END IF;
  IF (SELECT string_agg(installation_id || '|' || session_id::text, ',' ORDER BY installation_id)
        FROM public.user_session_devices
       WHERE user_id = '00000000-0000-0000-0000-0000000000e2'
         AND installation_id LIKE 'tivio-web-%')
     IS DISTINCT FROM
       'tivio-web-Browser1aaaaaaaaaaaaaa|00000000-0000-0000-0000-0000000000f5,'
       || 'tivio-web-Browser2bbbbbbbbbbbbbb|00000000-0000-0000-0000-0000000000f6' THEN
    RAISE EXCEPTION 'FAIL a browser id does not keep exactly one row per browser';
  END IF;
  IF EXISTS (SELECT 1 FROM auth.sessions WHERE id = '00000000-0000-0000-0000-0000000000f4') THEN
    RAISE EXCEPTION 'FAIL the older session of the same browser was not ended';
  END IF;
  IF has_function_privilege('anon', 'public.register_current_device(text,text,text,text,text)', 'EXECUTE')
     OR has_function_privilege('anon', 'public.list_my_sessions()', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL anon may call register_current_device or list_my_sessions';
  END IF;
  IF NOT has_function_privilege('authenticated', 'public.register_current_device(text,text,text,text,text)', 'EXECUTE')
     OR NOT has_function_privilege('authenticated', 'public.list_my_sessions()', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL authenticated may not call register_current_device or list_my_sessions';
  END IF;
  IF (SELECT count(*) FROM pg_proc
       WHERE oid IN ('public.register_current_device(text,text,text,text,text)'::regprocedure,
                     'public.list_my_sessions()'::regprocedure)
         AND prosecdef
         AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp']) <> 2 THEN
    RAISE EXCEPTION 'FAIL register_current_device or list_my_sessions lost SECURITY DEFINER or its search_path';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Tivio-Clients auf der Geräteseite"

# 11. Plugins entfernt (migration 26): no table, no sync RPC, no function
#     that reads or writes one; the functions that did keep their security
#     settings. The profile flag stays in the profile RPCs (the apps read
#     the row shape) but is always false, whoever writes it.
check_plugins=$(psql_admin -Atc "
  select (to_regclass('public.plugins') is null)
     and not exists (select 1 from pg_proc where proname like '%plugin%'
                      and pronamespace = 'public'::regnamespace)
     and not exists (select 1 from pg_proc p join pg_namespace n on n.oid = p.pronamespace
                      where n.nspname in ('public', 'tivio', 'tivio_private')
                        and p.prosrc ~ '\mplugins\M')")
[ "$check_plugins" = "t" ] || fail "plugins table, sync_push_plugins or a function using plugins still exists"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
BEGIN
  IF (SELECT count(*) FROM pg_proc
       WHERE oid IN ('public.get_sync_overview()'::regprocedure,
                     'public.sync_export_account_backup()'::regprocedure,
                     'public.delete_profile_scoped_data(uuid,integer)'::regprocedure)
         AND prosecdef
         AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp']) <> 3 THEN
    RAISE EXCEPTION 'FAIL overview, export or profile cleanup lost SECURITY DEFINER or its search_path';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_proc
       WHERE oid = 'public.sync_restore_account_backup(jsonb,text)'::regprocedure
         AND prosecdef
         AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp',
                               'tivio.skip_profile_defaults=on',
                               'tivio.restore_keeps_tivio=on']) THEN
    -- tivio.restore_keeps_tivio since migration 35.
    RAISE EXCEPTION 'FAIL the account restore lost SECURITY DEFINER, its search_path or skip_profile_defaults';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_proc AS p, unnest(p.proargnames) AS a(name)
       WHERE p.oid = 'public.sync_pull_profiles()'::regprocedure AND a.name = 'uses_primary_plugins') THEN
    RAISE EXCEPTION 'FAIL sync_pull_profiles no longer returns uses_primary_plugins (the apps read it)';
  END IF;
END $$;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a8', 'tivio-plugins@example.test');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000a8', true);
SET LOCAL ROLE authenticated;
SELECT public.sync_push_profiles(
  '[{"profile_index":1,"name":"Eins","uses_primary_plugins":true},
    {"profile_index":2,"name":"Zwei","uses_primary_addons":true,"uses_primary_plugins":true}]'::jsonb, 6);
SELECT * FROM public.sync_patch_profile(p_profile_id => 2, p_uses_primary_plugins => true);
-- A patch of nothing (all NULL, as Tivio sends the plugins flag) changes
-- nothing, not even updated_at.
RESET ROLE;
UPDATE public.profiles SET updated_at = '2020-01-01T00:00:00Z'
 WHERE user_id = '00000000-0000-0000-0000-0000000000a8' AND profile_index = 2;
SET LOCAL ROLE authenticated;
SELECT * FROM public.sync_patch_profile(p_profile_id => 2, p_uses_primary_plugins => NULL);
DO $$
BEGIN
  IF (SELECT updated_at FROM public.profiles
       WHERE user_id = '00000000-0000-0000-0000-0000000000a8' AND profile_index = 2)
     <> '2020-01-01T00:00:00Z' THEN
    RAISE EXCEPTION 'FAIL a patch of nothing wrote the profile';
  END IF;
END $$;
DO $$
DECLARE
  v_flags text;
BEGIN
  SELECT string_agg(profile_index || ':' || uses_primary_addons || ':' || uses_primary_plugins, ' '
                    ORDER BY profile_index)
    INTO v_flags
    FROM public.sync_pull_profiles();
  -- Since migration 35 the add-ons flag is always false too.
  IF v_flags IS DISTINCT FROM '1:false:false 2:false:false' THEN
    RAISE EXCEPTION 'FAIL the profile flag for plugins is not always false: %', v_flags;
  END IF;
  IF public.get_sync_overview() ? 'plugins'
     OR public.sync_export_account_backup()->'data' ? 'plugins' THEN
    RAISE EXCEPTION 'FAIL overview or account export still has plugins';
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "Plugins entfernt; the profile flag stays in the profile RPCs and is always false"


# 12. Zentrale Integrationen (migration 27, central integrations): the four
#     tables; the functions are SECURITY DEFINER with a fixed search_path,
#     tivio_app may call them, anon and authenticated may not. Guarded
#     settings write for a named account (conflict 40001), seen marks,
#     ledger, profile list, key hashes (never the key) and key writes that
#     keep the other fields of the row. Deleting a profile removes its ledger
#     and seen rows, deleting the account the rest (cascade).
tables=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name in ('integration_standards','integration_standard_keys','integration_ledger','integration_seen')")
[ "$tables" = "4" ] || fail "expected the 4 integration tables in schema tivio, got $tables"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_fn text;
BEGIN
  FOREACH v_fn IN ARRAY ARRAY[
    'tivio.integration_blobs()',
    'tivio.integration_write_blob(uuid,integer,text,jsonb,timestamptz)',
    'tivio.integration_mark_seen(uuid,integer,text)',
    'tivio.integration_record(uuid,integer,text,text,text)',
    'tivio.integration_ledger_for(uuid,integer)',
    'tivio.integration_profiles()',
    'tivio.integration_key_hashes(uuid,integer)',
    'tivio.integration_put_key(uuid,integer,text,text,text)',
    'tivio.integration_delete_key(uuid,integer,text,text)',
    'tivio.profile_tmdb_keys(uuid,integer)'
  ] LOOP
    IF to_regprocedure(v_fn) IS NULL THEN
      RAISE EXCEPTION 'FAIL % is missing', v_fn;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_proc WHERE oid = to_regprocedure(v_fn) AND prosecdef
                     AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp']) THEN
      RAISE EXCEPTION 'FAIL % is not SECURITY DEFINER with the fixed search_path', v_fn;
    END IF;
    IF NOT has_function_privilege('tivio_app', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL tivio_app may not call %', v_fn;
    END IF;
    IF has_function_privilege('anon', v_fn, 'EXECUTE')
       OR has_function_privilege('authenticated', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL anon or authenticated may call %', v_fn;
    END IF;
  END LOOP;
END $$;

-- Account e1 with profiles 1 (no row) and 2, three device states; account
-- e2 with profile 1 only.
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 'tivio-e1@example.test'),
  ('00000000-0000-0000-0000-0000000000e2', 'tivio-e2@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 2, 2, 'Zwei');
INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json, updated_at) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 1, 'tv', '{"a":1}', '2026-01-01T00:00:00Z'),
  ('00000000-0000-0000-0000-0000000000e1', 2, 'tv', '{"a":2,"keep":"x"}', '2026-01-01T00:00:00Z'),
  ('00000000-0000-0000-0000-0000000000e1', 2, 'mobile', '{"a":3}', '2026-01-01T00:00:00Z');
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 2, 'mdblist', '{"api_key":"md-e1-plain","other":"o"}');
-- A key stored with surrounding Unicode whitespace (written outside the app
-- push): its hash is the one of the trimmed key.
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 2, 'introdb',
   jsonb_build_object('api_key', chr(12288) || ' ik' || chr(9) || chr(10)));

SET LOCAL ROLE tivio_app;
DO $$
DECLARE
  v_at timestamptz;
BEGIN
  -- Device states, none seen yet.
  IF (SELECT string_agg(profile_id || ':' || platform || ':' || seen, ' ' ORDER BY profile_id, platform)
        FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1') IS DISTINCT FROM '1:tv:false 2:mobile:false 2:tv:false' THEN
    RAISE EXCEPTION 'FAIL integration_blobs does not list the three device states unseen';
  END IF;

  -- Guarded write: a wrong or missing expected timestamp is a conflict.
  BEGIN
    PERFORM tivio.integration_write_blob('00000000-0000-0000-0000-0000000000e1', 2, 'tv',
      '{"a":9,"keep":"x"}', '2025-01-01T00:00:00Z');
    RAISE EXCEPTION 'FAIL a write with a stale timestamp was accepted';
  EXCEPTION WHEN serialization_failure THEN NULL;
  END;
  BEGIN
    PERFORM tivio.integration_write_blob('00000000-0000-0000-0000-0000000000e1', 2, 'tv',
      '{"a":9,"keep":"x"}', NULL);
    RAISE EXCEPTION 'FAIL a write without a timestamp over an existing state was accepted';
  EXCEPTION WHEN serialization_failure THEN NULL;
  END;
  BEGIN
    PERFORM tivio.integration_write_blob('00000000-0000-0000-0000-0000000000e1', 3, 'tv',
      '{"a":9}', '2026-01-01T00:00:00Z');
    RAISE EXCEPTION 'FAIL a write with a timestamp to a missing state was accepted';
  EXCEPTION WHEN serialization_failure THEN NULL;
  END;
  IF (SELECT settings_json FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'tv')
     <> '{"a":2,"keep":"x"}' THEN
    RAISE EXCEPTION 'FAIL a refused write changed the state';
  END IF;
  v_at := tivio.integration_write_blob('00000000-0000-0000-0000-0000000000e1', 2, 'tv',
    '{"a":9,"keep":"x"}', '2026-01-01T00:00:00Z');
  IF v_at IS DISTINCT FROM (SELECT updated_at FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'tv')
     OR v_at = '2026-01-01T00:00:00Z' THEN
    RAISE EXCEPTION 'FAIL the write does not return the new updated_at';
  END IF;
  IF (SELECT settings_json FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'tv')
     <> '{"a":9,"keep":"x"}'
     OR (SELECT settings_json FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'mobile')
     <> '{"a":3}' THEN
    RAISE EXCEPTION 'FAIL the write did not land or touched the other device state';
  END IF;
  BEGIN
    PERFORM tivio.integration_write_blob('00000000-0000-0000-0000-0000000000e1', 2, 'web', '{}', NULL);
    RAISE EXCEPTION 'FAIL a write to platform web was accepted';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;

  -- Seen marks.
  PERFORM tivio.integration_mark_seen('00000000-0000-0000-0000-0000000000e1', 2, 'tv');
  PERFORM tivio.integration_mark_seen('00000000-0000-0000-0000-0000000000e1', 2, 'tv');
  IF (SELECT string_agg(profile_id || ':' || platform || ':' || seen, ' ' ORDER BY profile_id, platform)
        FROM tivio.integration_blobs()
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1') IS DISTINCT FROM '1:tv:false 2:mobile:false 2:tv:true' THEN
    RAISE EXCEPTION 'FAIL integration_mark_seen did not mark exactly the one state';
  END IF;
  IF (SELECT introduced FROM tivio.integration_seen
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'tv') THEN
    RAISE EXCEPTION 'FAIL a state seen after the introduction counts as introduced';
  END IF;

  -- Ledger: recording twice keeps one row.
  PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 2, 'tv', 'tmdb.enabled', 'h1');
  PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 2, 'tv', 'tmdb.enabled', 'h1');
  PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 2, 'keys', 'tmdb.api_key', 'h2');
  PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 1, 'mobile', 'tmdb.enabled', 'h3');
  IF (SELECT string_agg(platform || ':' || setting_id || ':' || value_hash, ' ' ORDER BY platform)
        FROM tivio.integration_ledger_for('00000000-0000-0000-0000-0000000000e1', 2))
     IS DISTINCT FROM 'keys:tmdb.api_key:h2 tv:tmdb.enabled:h1' THEN
    RAISE EXCEPTION 'FAIL integration_ledger_for does not list the two entries of profile 2';
  END IF;
  IF (SELECT count(*) FROM tivio.integration_ledger_for('00000000-0000-0000-0000-0000000000e1', 2)
       WHERE created_at = now() AND last_at = now()) <> 2 THEN
    RAISE EXCEPTION 'FAIL integration_ledger_for does not give when the entries were recorded';
  END IF;
  -- Recording again marks the entry as distributed last, keeps the first time.
  UPDATE tivio.integration_ledger
     SET created_at = now() - interval '1 hour', last_at = now() - interval '1 hour'
   WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND platform = 'tv';
  PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 2, 'tv', 'tmdb.enabled', 'h1');
  IF NOT EXISTS (SELECT 1 FROM tivio.integration_ledger_for('00000000-0000-0000-0000-0000000000e1', 2)
                  WHERE platform = 'tv' AND last_at = now() AND created_at = now() - interval '1 hour') THEN
    RAISE EXCEPTION 'FAIL recording again did not refresh last_at or changed created_at';
  END IF;
  BEGIN
    PERFORM tivio.integration_record('00000000-0000-0000-0000-0000000000e1', 2, 'web', 'x', 'h');
    RAISE EXCEPTION 'FAIL a ledger entry for platform web was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;

  -- Profiles of all accounts (profile 1 also without a row), never Root.
  IF (SELECT string_agg(email || ':' || profile_id || ':' || profile_name, ' ' ORDER BY email, profile_id)
        FROM tivio.integration_profiles()
       WHERE user_id IN ('00000000-0000-0000-0000-0000000000e1', '00000000-0000-0000-0000-0000000000e2'))
     IS DISTINCT FROM 'tivio-e1@example.test:1: tivio-e1@example.test:2:Zwei tivio-e2@example.test:1:' THEN
    RAISE EXCEPTION 'FAIL integration_profiles: %', (SELECT string_agg(email || ':' || profile_id || ':' || profile_name, ' ')
        FROM tivio.integration_profiles());
  END IF;

  -- Keys: put keeps the other fields, hashes are 64 hex characters of the
  -- key, the key itself never leaves.
  PERFORM tivio.integration_put_key('00000000-0000-0000-0000-0000000000e1', 2, 'tmdb', 'api_key', 'tmdb-e1-plain');
  PERFORM tivio.integration_put_key('00000000-0000-0000-0000-0000000000e1', 2, 'mdblist', 'api_key', 'md-e1-new');
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT credential_json FROM public.provider_credentials
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND provider = 'mdblist')
     <> '{"api_key":"md-e1-new","other":"o"}'
     OR (SELECT credential_json FROM public.provider_credentials
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2 AND provider = 'tmdb')
     <> '{"api_key":"tmdb-e1-plain"}' THEN
    RAISE EXCEPTION 'FAIL integration_put_key did not write the field or lost another one';
  END IF;
END $$;
SET LOCAL ROLE tivio_app;
DO $$
DECLARE
  v_n integer;
BEGIN
  SELECT count(*) INTO v_n
    FROM tivio.integration_key_hashes('00000000-0000-0000-0000-0000000000e1', 2) AS k
   WHERE k.value_hash ~ '^[0-9a-f]{64}$'
     AND ((k.provider = 'tmdb' AND k.field = 'api_key'
           AND k.value_hash = 'd5af435efecacecb3f3f2538c8d5e0a53487d637fc8958652d592d801ed9a06f')  -- sha256 of tmdb-e1-plain
       OR (k.provider = 'mdblist' AND k.field = 'api_key'
           AND k.value_hash = 'de41ddb1f2940702030f6cf3f22504dd23eb9c2b9e130f1bc6d69b0b67a499a8')  -- sha256 of md-e1-new
       OR (k.provider = 'mdblist' AND k.field = 'other'
           AND k.value_hash = '65c74c15a686187bb6bbf9958f494fc6b80068034a659a9ad44991b08c58f2d2')  -- sha256 of o
       OR (k.provider = 'introdb' AND k.field = 'api_key'
           AND k.value_hash = '72a7ab318788b3628e9f10ad3dcb0ee63eeb1dd0ce0f246fdab0740a391f8fae'));  -- sha256 of ik (trimmed)
  IF v_n <> 4 OR (SELECT count(*) FROM tivio.integration_key_hashes('00000000-0000-0000-0000-0000000000e1', 2)) <> 4 THEN
    RAISE EXCEPTION 'FAIL integration_key_hashes does not return the sha256 hex of each key field';
  END IF;
  IF EXISTS (SELECT 1 FROM tivio.integration_key_hashes('00000000-0000-0000-0000-0000000000e1', 2) AS k
              WHERE k::text LIKE '%plain%' OR k::text LIKE '%md-e1-new%') THEN
    RAISE EXCEPTION 'FAIL integration_key_hashes returns a key';
  END IF;
  BEGIN
    PERFORM tivio.integration_put_key('00000000-0000-0000-0000-0000000000e1', 2, 'tmdb', 'client_id', 'x');
    RAISE EXCEPTION 'FAIL a key field the provider does not have was accepted';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;
  BEGIN
    PERFORM tivio.integration_put_key('00000000-0000-0000-0000-0000000000e1', 2, 'tmdb', 'api_key', '  ');
    RAISE EXCEPTION 'FAIL a blank key was accepted';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;

  -- Delete: the field goes, the row stays while other fields remain, an
  -- empty row goes.
  PERFORM tivio.integration_delete_key('00000000-0000-0000-0000-0000000000e1', 2, 'mdblist', 'api_key');
  PERFORM tivio.integration_delete_key('00000000-0000-0000-0000-0000000000e1', 2, 'tmdb', 'api_key');
  PERFORM tivio.integration_delete_key('00000000-0000-0000-0000-0000000000e1', 2, 'introdb', 'api_key');
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT string_agg(provider || '=' || credential_json::text, ' ' ORDER BY provider)
        FROM public.provider_credentials
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2)
     IS DISTINCT FROM 'mdblist={"other": "o"}' THEN
    RAISE EXCEPTION 'FAIL integration_delete_key left the wrong rows';
  END IF;
END $$;

-- Deleting profile 2 removes its ledger and seen rows, not those of profile 1.
INSERT INTO tivio.integration_seen (user_id, profile_id, platform, introduced) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 1, 'tv', true);
SELECT public.delete_profile_scoped_data('00000000-0000-0000-0000-0000000000e1', 2);
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.integration_ledger
              WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2)
     OR EXISTS (SELECT 1 FROM tivio.integration_seen
              WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 2) THEN
    RAISE EXCEPTION 'FAIL deleting the profile kept its ledger or seen rows';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM tivio.integration_ledger
              WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 1)
     OR NOT EXISTS (SELECT 1 FROM tivio.integration_seen
              WHERE user_id = '00000000-0000-0000-0000-0000000000e1' AND profile_id = 1) THEN
    RAISE EXCEPTION 'FAIL deleting profile 2 removed rows of profile 1';
  END IF;
END $$;
-- Deleting the account removes the rest.
DELETE FROM auth.users WHERE id = '00000000-0000-0000-0000-0000000000e1';
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.integration_ledger WHERE user_id = '00000000-0000-0000-0000-0000000000e1')
     OR EXISTS (SELECT 1 FROM tivio.integration_seen WHERE user_id = '00000000-0000-0000-0000-0000000000e1') THEN
    RAISE EXCEPTION 'FAIL deleting the account kept ledger or seen rows';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Zentrale Integrationen"

# 13. Tivio-Schlüssel (migration 28): the table exists, tivio_app has (at least)
#     the four table rights, anon and authenticated none, and the name is
#     restricted to lower-case letters, digits and underscores.
exists=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name = 'tivio_keys'")
[ "$exists" = "1" ] || fail "expected tivio.tivio_keys, got $exists"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_priv text;
BEGIN
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.tivio_keys', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.tivio_keys', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.tivio_keys', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.tivio_keys', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.tivio_keys';
  END IF;
  INSERT INTO tivio.tivio_keys (name, sealed) VALUES ('tvdb_apikey', '\x00');
  BEGIN
    INSERT INTO tivio.tivio_keys (name, sealed) VALUES ('Bad Name', '\x00');
    RAISE EXCEPTION 'FAIL tivio_keys accepted an invalid name';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
END $$;
ROLLBACK;
SQL
ok "Tivio-Schlüssel"

# 14. Rollout-Versionen (migration 29, "wer zuletzt ändert, gewinnt"): every
#     standard value and key carries a version from tivio.integration_version_seq
#     (a new row takes the next one); a removed key stays as a tombstone (no
#     sealed key, removed = true, the hash kept). integration_delivered holds
#     the version last delivered per profile, device state or keys; tivio_app
#     has the table rights and the sequence, anon and authenticated nothing;
#     the two functions are SECURITY DEFINER with the fixed search_path. A
#     delivered version only goes up. Deleting a profile removes its rows,
#     deleting the account the rest (cascade).
exists=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name = 'integration_delivered'")
[ "$exists" = "1" ] || fail "expected tivio.integration_delivered, got $exists"
columns=$(psql_admin -Atc "select string_agg(table_name || '.' || column_name || '|' || data_type || '|' || is_nullable, ' ' order by table_name, column_name)
  from information_schema.columns
 where table_schema = 'tivio'
   and ((table_name in ('integration_standards', 'integration_standard_keys') and column_name = 'version')
        or (table_name = 'integration_standard_keys' and column_name in ('removed', 'sealed')))")
[ "$columns" = "integration_standard_keys.removed|boolean|NO integration_standard_keys.sealed|bytea|YES integration_standard_keys.version|bigint|NO integration_standards.version|bigint|NO" ] \
    || fail "unexpected version/tombstone columns: $columns"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_fn text;
  v_priv text;
BEGIN
  IF to_regclass('tivio.integration_version_seq') IS NULL THEN
    RAISE EXCEPTION 'FAIL tivio.integration_version_seq is missing';
  END IF;
  IF NOT has_sequence_privilege('tivio_app', 'tivio.integration_version_seq', 'USAGE') THEN
    RAISE EXCEPTION 'FAIL tivio_app may not use tivio.integration_version_seq';
  END IF;
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.integration_delivered', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.integration_delivered', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.integration_delivered', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.integration_delivered', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.integration_delivered';
  END IF;
  FOREACH v_fn IN ARRAY ARRAY[
    'tivio.integration_delivered_for(uuid,integer)',
    'tivio.integration_deliver(uuid,integer,text,text,bigint)'
  ] LOOP
    IF to_regprocedure(v_fn) IS NULL THEN
      RAISE EXCEPTION 'FAIL % is missing', v_fn;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_proc WHERE oid = to_regprocedure(v_fn) AND prosecdef
                     AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp']) THEN
      RAISE EXCEPTION 'FAIL % is not SECURITY DEFINER with the fixed search_path', v_fn;
    END IF;
    IF NOT has_function_privilege('tivio_app', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL tivio_app may not call %', v_fn;
    END IF;
    IF has_function_privilege('anon', v_fn, 'EXECUTE')
       OR has_function_privilege('authenticated', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL anon or authenticated may call %', v_fn;
    END IF;
  END LOOP;
END $$;

INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000e3', 'tivio-e3@example.test');

SET LOCAL ROLE tivio_app;
DO $$
DECLARE
  v_first bigint;
  v_second bigint;
BEGIN
  -- New standards take the next version of the sequence.
  DELETE FROM tivio.integration_standards WHERE setting_id IN ('schema.a', 'schema.b');
  INSERT INTO tivio.integration_standards (setting_id, value) VALUES ('schema.a', 'true')
    RETURNING version INTO v_first;
  INSERT INTO tivio.integration_standards (setting_id, value) VALUES ('schema.b', 'true')
    RETURNING version INTO v_second;
  IF v_first IS NULL OR v_second <= v_first THEN
    RAISE EXCEPTION 'FAIL standards do not take increasing versions (%, %)', v_first, v_second;
  END IF;

  -- A key row is either a sealed key or a tombstone without one.
  DELETE FROM tivio.integration_standard_keys WHERE provider = 'schema-key';
  INSERT INTO tivio.integration_standard_keys (provider, sealed, key_hash)
  VALUES ('schema-key', '\x00', repeat('a', 64))
  RETURNING version INTO v_first;
  IF v_first <= v_second THEN
    RAISE EXCEPTION 'FAIL a standard key does not take the next version';
  END IF;
  UPDATE tivio.integration_standard_keys
     SET sealed = NULL, removed = true, version = nextval('tivio.integration_version_seq')
   WHERE provider = 'schema-key';
  BEGIN
    UPDATE tivio.integration_standard_keys SET removed = false WHERE provider = 'schema-key';
    RAISE EXCEPTION 'FAIL a key row without a sealed key was accepted as not removed';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
  BEGIN
    UPDATE tivio.integration_standard_keys SET sealed = '\x00' WHERE provider = 'schema-key';
    RAISE EXCEPTION 'FAIL a tombstone with a sealed key was accepted';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;

  -- Delivered versions: upsert, never lowered.
  PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 1, 'tv', 'schema.a', 5);
  PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 1, 'tv', 'schema.a', 7);
  PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 1, 'tv', 'schema.a', 6);
  PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 1, 'keys', 'tmdb', 3);
  PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 2, 'mobile', 'schema.a', 4);
  IF (SELECT string_agg(platform || ':' || setting_id || ':' || version, ' ' ORDER BY platform, setting_id)
        FROM tivio.integration_delivered_for('00000000-0000-0000-0000-0000000000e3', 1))
     IS DISTINCT FROM 'keys:tmdb:3 tv:schema.a:7' THEN
    RAISE EXCEPTION 'FAIL integration_delivered_for: %', (SELECT string_agg(platform || ':' || setting_id || ':' || version, ' ')
        FROM tivio.integration_delivered_for('00000000-0000-0000-0000-0000000000e3', 1));
  END IF;
  BEGIN
    PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 1, 'web', 'schema.a', 1);
    RAISE EXCEPTION 'FAIL integration_deliver accepted an unknown platform';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
  BEGIN
    PERFORM tivio.integration_deliver('00000000-0000-0000-0000-0000000000e3', 7, 'tv', 'schema.a', 1);
    RAISE EXCEPTION 'FAIL integration_deliver accepted profile 7';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
END $$;
RESET ROLE;

-- Deleting profile 2 removes its delivered rows, not those of profile 1.
SELECT public.delete_profile_scoped_data('00000000-0000-0000-0000-0000000000e3', 2);
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.integration_delivered
              WHERE user_id = '00000000-0000-0000-0000-0000000000e3' AND profile_id = 2) THEN
    RAISE EXCEPTION 'FAIL deleting the profile kept its delivered rows';
  END IF;
  IF (SELECT count(*) FROM tivio.integration_delivered
       WHERE user_id = '00000000-0000-0000-0000-0000000000e3' AND profile_id = 1) <> 2 THEN
    RAISE EXCEPTION 'FAIL deleting profile 2 removed delivered rows of profile 1';
  END IF;
END $$;
-- Deleting the account removes the rest.
DELETE FROM auth.users WHERE id = '00000000-0000-0000-0000-0000000000e3';
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.integration_delivered
              WHERE user_id = '00000000-0000-0000-0000-0000000000e3') THEN
    RAISE EXCEPTION 'FAIL deleting the account kept delivered rows';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Rollout-Versionen"

# 15. Reihenfolge je Serie (migration 30): the table exists, tivio_app has the
#     four table rights, anon and authenticated none, and both order columns
#     accept only aired, dvd and absolute. Same rights for tivio.tivio_settings
#     (Tivio's own switches), whose names are restricted like tivio_keys.
exists=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name = 'series_order'")
[ "$exists" = "1" ] || fail "expected tivio.series_order, got $exists"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_priv text;
BEGIN
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.series_order', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.series_order', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.series_order', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.series_order', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.series_order';
  END IF;
  INSERT INTO tivio.series_order (tvdb_series, override, detected, detected_at)
  VALUES (4711, 'dvd', 'absolute', now());
  INSERT INTO tivio.series_order (tvdb_series) VALUES (4712);
  BEGIN
    INSERT INTO tivio.series_order (tvdb_series, override) VALUES (4713, 'random');
    RAISE EXCEPTION 'FAIL series_order accepted an unknown override';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
  BEGIN
    INSERT INTO tivio.series_order (tvdb_series, detected) VALUES (4714, 'default');
    RAISE EXCEPTION 'FAIL series_order accepted an unknown detected order';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000030') THEN
    RAISE EXCEPTION 'FAIL migration 30 is not recorded';
  END IF;
  -- Tivio's own switches (tivio.tivio_settings): tivio_app only, names
  -- of lower-case letters, digits and underscores.
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.tivio_settings', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.tivio_settings', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.tivio_settings', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.tivio_settings', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.tivio_settings';
  END IF;
  INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_series_meta_test', 'true');
  BEGIN
    INSERT INTO tivio.tivio_settings (name, value) VALUES ('Bad-Name', 'true');
    RAISE EXCEPTION 'FAIL tivio_settings accepted a bad name';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
END $$;
ROLLBACK;
SQL
ok "Reihenfolge je Serie"

# 16. Gesehen mit Folgen-Kennung (migration 30): watched_items and
#     watched_item_events carry a nullable video_id; an episode with a
#     video_id is unique per (user, profile, content_id, video_id), one
#     without it per numbers as before; the RPCs take and return it with
#     unchanged arguments (video_id last in results) and the same security
#     settings (SECURITY DEFINER, pinned search_path, no PUBLIC/anon). Only
#     a fixed episode id (`^(tt…|tvdb:…):tvdb:…$`, trimmed) is kept as
#     video_id; a delete key without one removes only records without one.
cols=$(psql_admin -Atc "select count(*) from information_schema.columns where table_schema = 'public' and table_name in ('watched_items','watched_item_events') and column_name = 'video_id' and data_type = 'text' and is_nullable = 'YES'")
[ "$cols" = "2" ] || fail "expected nullable text video_id in watched_items and watched_item_events, got $cols"
psql_admin -q >/dev/null <<'SQL'
DO $$
DECLARE
  v_fn regprocedure;
BEGIN
  IF pg_get_function_result('public.sync_pull_watched_items_delta(integer,bigint,integer)'::regprocedure)
       <> 'TABLE(event_id bigint, operation text, content_id text, content_type text, title text, season integer, episode integer, watched_at bigint, video_id text)' THEN
    RAISE EXCEPTION 'FAIL sync_pull_watched_items_delta result: %',
      pg_get_function_result('public.sync_pull_watched_items_delta(integer,bigint,integer)'::regprocedure);
  END IF;
  IF pg_get_function_result('public.sync_pull_watched_items(integer,integer,integer)'::regprocedure)
       <> 'SETOF watched_items' THEN
    RAISE EXCEPTION 'FAIL sync_pull_watched_items no longer returns SETOF watched_items';
  END IF;
  IF (SELECT pronargdefaults FROM pg_proc WHERE oid = 'public.sync_pull_watched_items_delta(integer,bigint,integer)'::regprocedure) <> 3
     OR (SELECT pronargdefaults FROM pg_proc WHERE oid = 'public.sync_pull_watched_items(integer,integer,integer)'::regprocedure) <> 3
     OR (SELECT pronargdefaults FROM pg_proc WHERE oid = 'public.sync_push_watched_items(jsonb,integer)'::regprocedure) <> 1
     OR (SELECT pronargdefaults FROM pg_proc WHERE oid = 'public.sync_delete_watched_items(jsonb,integer)'::regprocedure) <> 1 THEN
    RAISE EXCEPTION 'FAIL watched RPC defaults changed';
  END IF;
  FOREACH v_fn IN ARRAY ARRAY[
    'public.sync_push_watched_items(jsonb,integer)',
    'public.sync_push_watched_items(jsonb,integer,text)',
    'public.sync_pull_watched_items(integer,integer,integer)',
    'public.sync_pull_watched_items_delta(integer,bigint,integer)',
    'public.sync_delete_watched_items(jsonb,integer)',
    'public.sync_delete_watched_items(jsonb,integer,text)',
    'public.sync_push_watch_progress(jsonb,integer)'
  ]::regprocedure[] LOOP
    IF NOT (SELECT prosecdef FROM pg_proc WHERE oid = v_fn) THEN
      RAISE EXCEPTION 'FAIL % is not SECURITY DEFINER', v_fn;
    END IF;
    IF (SELECT proconfig FROM pg_proc WHERE oid = v_fn)
         IS DISTINCT FROM ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp'] THEN
      RAISE EXCEPTION 'FAIL % search_path: %', v_fn, (SELECT proconfig FROM pg_proc WHERE oid = v_fn);
    END IF;
    IF has_function_privilege('anon', v_fn, 'EXECUTE')
       OR (SELECT proacl FROM pg_proc WHERE oid = v_fn) IS NULL
       OR EXISTS (SELECT 1 FROM pg_proc p, aclexplode(p.proacl) a WHERE p.oid = v_fn AND a.grantee = 0) THEN
      RAISE EXCEPTION 'FAIL % executable by PUBLIC or anon', v_fn;
    END IF;
    IF NOT has_function_privilege('authenticated', v_fn, 'EXECUTE')
       OR NOT has_function_privilege('service_role', v_fn, 'EXECUTE')
       OR NOT has_function_privilege('postgres', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL % lost its grants', v_fn;
    END IF;
  END LOOP;
  IF NOT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'idx_watched_items_unique'
                   AND indexdef LIKE 'CREATE UNIQUE INDEX % WHERE (video_id IS NULL)') THEN
    RAISE EXCEPTION 'FAIL idx_watched_items_unique is not limited to rows without video_id';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'idx_watched_items_video'
                   AND indexdef = 'CREATE UNIQUE INDEX idx_watched_items_video ON public.watched_items USING btree (user_id, profile_id, content_id, video_id) WHERE (video_id IS NOT NULL)') THEN
    RAISE EXCEPTION 'FAIL idx_watched_items_video missing or different';
  END IF;
END $$;
SQL
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000f6', 'tivio-f6@example.test');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000f6', true);
SET LOCAL ROLE authenticated;

-- push_without_video_id_like_before: an old app's push, twice; one row per
-- numbers, the latest time wins, video_id stays NULL in rows and events
-- (an empty video_id counts as none).
SELECT public.sync_push_watched_items('[{"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":2,"watched_at":100}]'::jsonb, 1);
SELECT public.sync_push_watched_items('[{"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":2,"watched_at":200},
                                        {"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":2,"watched_at":150},
                                        {"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":2,"video_id":""}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0903747') <> 1 THEN
    RAISE EXCEPTION 'FAIL push_without_video_id_like_before: expected one row';
  END IF;
  IF (SELECT watched_at FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0903747') <> 200
     OR (SELECT video_id FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0903747') IS NOT NULL THEN
    RAISE EXCEPTION 'FAIL push_without_video_id_like_before: row changed differently than before';
  END IF;
  IF (SELECT count(*) FROM public.sync_pull_watched_items_delta(1, 0, 1000) WHERE content_id = 'tt0903747') <> 2
     OR EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 1000) WHERE content_id = 'tt0903747' AND video_id IS NOT NULL) THEN
    RAISE EXCEPTION 'FAIL push_without_video_id_like_before: events differ';
  END IF;
END $$;

-- push_with_video_id_roundtrips: video_id comes back from pull and delta; a
-- second push of the same video_id updates that row (numbers included).
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":"tt0118480:tvdb:7497869"}]'::jsonb, 1);
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":300,"video_id":"tt0118480:tvdb:7497869"}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND video_id = 'tt0118480:tvdb:7497869'
          AND season = 1 AND episode = 2 AND watched_at = 300) <> 1
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0118480') <> 1 THEN
    RAISE EXCEPTION 'FAIL push_with_video_id_roundtrips: pull';
  END IF;
  IF (SELECT count(*) FROM public.sync_pull_watched_items_delta(1, 0, 1000)
        WHERE content_id = 'tt0118480' AND video_id = 'tt0118480:tvdb:7497869') <> 2 THEN
    RAISE EXCEPTION 'FAIL push_with_video_id_roundtrips: delta';
  END IF;
END $$;

-- two_episodes_same_numbers_different_video_id_both_kept: the same numbers
-- in two orders are two episodes; a row without video_id stays a third.
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":400,"video_id":"tt0118480:tvdb:85751"},
                                        {"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":400}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 1 AND episode = 2) <> 3 THEN
    RAISE EXCEPTION 'FAIL two_episodes_same_numbers_different_video_id_both_kept';
  END IF;
END $$;

-- Deleting with video_id removes exactly that row and names it in the
-- event; deleting by numbers works as before.
SELECT public.sync_delete_watched_items('[{"content_id":"tt0118480","season":1,"episode":2,"video_id":"tt0118480:tvdb:85751"}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0118480') <> 2
     OR EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id = 'tt0118480:tvdb:85751') THEN
    RAISE EXCEPTION 'FAIL delete with video_id';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 1000)
                   WHERE operation = 'delete' AND video_id = 'tt0118480:tvdb:85751') THEN
    RAISE EXCEPTION 'FAIL delete event without video_id';
  END IF;
END $$;
SELECT public.sync_delete_watched_items('[{"content_id":"tt0903747","season":1,"episode":2}]'::jsonb, 1);
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0903747') THEN
    RAISE EXCEPTION 'FAIL delete by numbers';
  END IF;
END $$;

-- video_id_only_fixed_ids: a fixed id is trimmed; anything else counts as
-- none (the record goes by numbers).
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":2,"episode":1,"watched_at":500,"video_id":"  tt0118480:tvdb:85770 "},
                                        {"content_id":"tvdb:72449","content_type":"series","season":2,"episode":2,"watched_at":500,"video_id":"tvdb:72449:tvdb:85771"},
                                        {"content_id":"tt0118480","content_type":"series","season":2,"episode":3,"watched_at":500,"video_id":"tt0118480:2:3"},
                                        {"content_id":"tt0118480","content_type":"series","season":2,"episode":4,"watched_at":500,"video_id":"kitsu:4629:tvdb:85773"},
                                        {"content_id":"tt0118480","content_type":"series","season":2,"episode":5,"watched_at":500,"video_id":"tt0118480:tvdb:85774x"}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 2 AND episode = 1 AND video_id = 'tt0118480:tvdb:85770') <> 1
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1)
           WHERE content_id = 'tvdb:72449' AND video_id = 'tvdb:72449:tvdb:85771') <> 1 THEN
    RAISE EXCEPTION 'FAIL video_id_only_fixed_ids: a fixed id was not kept (trimmed)';
  END IF;
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 2 AND episode IN (3, 4, 5) AND video_id IS NULL) <> 3 THEN
    RAISE EXCEPTION 'FAIL video_id_only_fixed_ids: another id was kept: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w WHERE season = 2);
  END IF;
END $$;

-- delete_without_video_id_keeps_fixed_rows: a key without video_id (or
-- with anything but a fixed id) deletes only the record without one; the
-- record with a fixed id at the same numbers stays.
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":2,"episode":1,"watched_at":600}]'::jsonb, 1);
SELECT public.sync_delete_watched_items('[{"content_id":"tt0118480","season":2,"episode":1}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 2 AND episode = 1) <> 1
     OR (SELECT video_id FROM public.sync_pull_watched_items(1)
           WHERE content_id = 'tt0118480' AND season = 2 AND episode = 1) IS DISTINCT FROM 'tt0118480:tvdb:85770' THEN
    RAISE EXCEPTION 'FAIL delete_without_video_id_keeps_fixed_rows: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w WHERE season = 2);
  END IF;
END $$;
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":2,"episode":1,"watched_at":700}]'::jsonb, 1);
SELECT public.sync_delete_watched_items('[{"content_id":"tt0118480","season":2,"episode":1,"video_id":"tt0118480:2:1"}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 2 AND episode = 1) <> 1
     OR NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id = 'tt0118480:tvdb:85770') THEN
    RAISE EXCEPTION 'FAIL delete with an invalid video_id: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w WHERE season = 2);
  END IF;
END $$;
-- A trimmed fixed id deletes its record.
SELECT public.sync_delete_watched_items('[{"content_id":"tt0118480","season":2,"episode":1,"video_id":" tt0118480:tvdb:85770 "}]'::jsonb, 1);
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id = 'tt0118480:tvdb:85770') THEN
    RAISE EXCEPTION 'FAIL delete with a trimmed fixed id';
  END IF;
END $$;

-- Watch progress past 90 % still marks the episode watched (its conflict
-- target follows the new index), twice without error; an episode already
-- watched with a video_id gets no second row.
SELECT public.sync_push_watch_progress('[{"content_id":"tt0944947","content_type":"series","video_id":"tt0944947:1:1","season":1,"episode":1,"position":3500000,"duration":3600000,"last_watched":1795000000000}]'::jsonb, 1);
SELECT public.sync_push_watch_progress('[{"content_id":"tt0944947","content_type":"series","video_id":"tt0944947:1:1","season":1,"episode":1,"position":3550000,"duration":3600000,"last_watched":1795000100000}]'::jsonb, 1);
SELECT public.sync_push_watched_items('[{"content_id":"tt7777777","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":"tt7777777:tvdb:1"}]'::jsonb, 1);
SELECT public.sync_push_watch_progress('[{"content_id":"tt7777777","content_type":"series","video_id":"tt7777777:tvdb:1","season":1,"episode":1,"position":3500000,"duration":3600000,"last_watched":1795000000000}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0944947' AND video_id IS NULL) <> 1 THEN
    RAISE EXCEPTION 'FAIL watch progress no longer marks watched';
  END IF;
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt7777777') <> 1 THEN
    RAISE EXCEPTION 'FAIL watch progress added a second row for an episode watched with video_id';
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "Gesehen mit Folgen-Kennung"

# 16b. Folgen-Kennung beim Fortschritt-Abschluss und in Sicherungen
#      (migration 30): a completed progress with a fixed episode id marks
#      the episode watched under that id, once; the account backup keeps
#      video_id and a backup without it (older format) still restores.
psql_admin -q >/dev/null <<'SQL'
DO $$
DECLARE
  v_fn regprocedure;
BEGIN
  FOREACH v_fn IN ARRAY ARRAY[
    'public.sync_export_account_backup()',
    'public.sync_restore_account_backup(jsonb,text)'
  ]::regprocedure[] LOOP
    IF NOT (SELECT prosecdef FROM pg_proc WHERE oid = v_fn)
       OR NOT ((SELECT proconfig FROM pg_proc WHERE oid = v_fn)
               @> ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp'])
       OR has_function_privilege('anon', v_fn, 'EXECUTE')
       OR NOT has_function_privilege('authenticated', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL % security settings changed', v_fn;
    END IF;
  END LOOP;
  IF NOT ((SELECT proconfig FROM pg_proc
            WHERE oid = 'public.sync_restore_account_backup(jsonb,text)'::regprocedure)
           @> ARRAY['tivio.skip_profile_defaults=on']) THEN
    RAISE EXCEPTION 'FAIL sync_restore_account_backup lost tivio.skip_profile_defaults';
  END IF;
END $$;
SQL
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000f7', 'tivio-f7@example.test');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000f7', true);
SET LOCAL ROLE authenticated;

-- progress_completion_keeps_the_fixed_id
SELECT public.sync_push_watch_progress('[{"content_id":"tt0118480","content_type":"series","video_id":"tt0118480:tvdb:7497869","season":1,"episode":1,"position":5500000,"duration":5800000,"last_watched":1795000000000}]'::jsonb, 1);
SELECT public.sync_push_watch_progress('[{"content_id":"tt0118480","content_type":"series","video_id":"tt0118480:tvdb:7497869","season":1,"episode":1,"position":5600000,"duration":5800000,"last_watched":1795000100000}]'::jsonb, 1);
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":1,"episode":1,"watched_at":1795000200000,"video_id":"tt0118480:tvdb:7497869"}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0118480') <> 1
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1)
           WHERE content_id = 'tt0118480' AND video_id = 'tt0118480:tvdb:7497869'
             AND watched_at = 1795000200000) <> 1 THEN
    RAISE EXCEPTION 'FAIL progress completion: % rows',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w);
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 1000)
                   WHERE operation = 'upsert' AND video_id = 'tt0118480:tvdb:7497869') THEN
    RAISE EXCEPTION 'FAIL progress completion event without video_id';
  END IF;
END $$;
-- A progress id that is no fixed episode id stays a record by numbers.
SELECT public.sync_push_watch_progress('[{"content_id":"tt0944947","content_type":"series","video_id":"tt0944947:1:1","season":1,"episode":1,"position":3500000,"duration":3600000,"last_watched":1795000000000}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0944947' AND video_id IS NULL) <> 1 THEN
    RAISE EXCEPTION 'FAIL progress completion without a fixed id';
  END IF;
END $$;

-- backup_keeps_video_id: same numbers, two fixed ids and one without.
SELECT public.sync_push_watched_items('[{"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":10,"video_id":"tt0118480:tvdb:85751"},
                                        {"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":11,"video_id":"tt0118480:tvdb:85752"},
                                        {"content_id":"tt0118480","content_type":"series","season":1,"episode":2,"watched_at":12}]'::jsonb, 1);
DO $$
DECLARE
  v_backup jsonb;
  v_result jsonb;
BEGIN
  v_backup := public.sync_export_account_backup();
  IF (SELECT count(*) FROM jsonb_array_elements(v_backup->'data'->'watched_items') x
        WHERE x->>'video_id' IN ('tt0118480:tvdb:85751', 'tt0118480:tvdb:85752')) <> 2 THEN
    RAISE EXCEPTION 'FAIL export without video_id: %', v_backup->'data'->'watched_items';
  END IF;
  v_result := public.sync_restore_account_backup(v_backup, 'replace');
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tt0118480' AND season = 1 AND episode = 2) <> 3
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1)
           WHERE video_id IN ('tt0118480:tvdb:85751', 'tt0118480:tvdb:85752', 'tt0118480:tvdb:7497869')) <> 3 THEN
    RAISE EXCEPTION 'FAIL restore lost video_id: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w);
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 100000)
                   WHERE operation = 'upsert' AND video_id = 'tt0118480:tvdb:85752'
                     AND event_id > (SELECT max(event_id) - 10 FROM public.sync_pull_watched_items_delta(1, 0, 100000))) THEN
    RAISE EXCEPTION 'FAIL restore events without video_id';
  END IF;

  -- old_backup_restores: watched records without the video_id field.
  v_backup := jsonb_set(v_backup, '{data,watched_items}',
    '[{"profile_id":1,"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":1,"watched_at":5,"created_at":"2026-01-01T00:00:00Z"},
      {"profile_id":1,"content_id":"tt0903747","content_type":"series","title":"BB","season":1,"episode":2,"watched_at":6,"created_at":"2026-01-01T00:00:00Z"}]');
  v_result := public.sync_restore_account_backup(v_backup, 'replace');
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)) <> 2
     OR EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id IS NOT NULL) THEN
    RAISE EXCEPTION 'FAIL restore of an old backup: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w);
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "Folgen-Kennung beim Fortschritt-Abschluss und in Sicherungen"

# 17. TMDB-Zuordnung (migration 31): tivio.tmdb_ids exists, tivio_app has the
#     four table rights, anon and authenticated none; kind and the IMDb id
#     are checked, the primary key is (kind, tmdb), imdb is indexed.
exists=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name = 'tmdb_ids'")
[ "$exists" = "1" ] || fail "expected tivio.tmdb_ids, got $exists"
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_priv text;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000031') THEN
    RAISE EXCEPTION 'FAIL migration 31 is not recorded';
  END IF;
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.tmdb_ids', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.tmdb_ids', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.tmdb_ids', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.tmdb_ids', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.tmdb_ids';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_indexes
                  WHERE schemaname = 'tivio' AND tablename = 'tmdb_ids' AND indexdef LIKE '%(imdb)%') THEN
    RAISE EXCEPTION 'FAIL tivio.tmdb_ids has no index on imdb';
  END IF;
  INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb) VALUES ('series', 1, 'tt0118480', 72449);
  INSERT INTO tivio.tmdb_ids (kind, tmdb) VALUES ('movie', 1);
  BEGIN
    INSERT INTO tivio.tmdb_ids (kind, tmdb) VALUES ('series', 1);
    RAISE EXCEPTION 'FAIL tmdb_ids accepted a duplicate (kind, tmdb)';
  EXCEPTION WHEN unique_violation THEN
    NULL;
  END;
  BEGIN
    INSERT INTO tivio.tmdb_ids (kind, tmdb) VALUES ('episode', 2);
    RAISE EXCEPTION 'FAIL tmdb_ids accepted an unknown kind';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
  BEGIN
    INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb) VALUES ('movie', 3, 'nm123');
    RAISE EXCEPTION 'FAIL tmdb_ids accepted a bad IMDb id';
  EXCEPTION WHEN check_violation THEN
    NULL;
  END;
END $$;
ROLLBACK;
SQL
ok "TMDB-Zuordnung"

# 18. Weitere Folgen-Kennungen (migration 32): the fixed episode ids of
#     Tivio's own lists, `tmdb:<series>:tvdb:<episode>` and
#     `<series>:tmdb:<episode>` (series tt…, tvdb:… or tmdb:…), are kept
#     like migration 30's: push, pull, delta, delete by id and a completed
#     progress; other forms still count as none.
psql_admin -q >/dev/null <<'SQL'
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000032') THEN
    RAISE EXCEPTION 'FAIL migration 32 is not recorded';
  END IF;
END $$;
SQL
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000f8', 'tivio-f8@example.test');
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000f8', true);
SET LOCAL ROLE authenticated;

-- new_forms_roundtrip: each form is kept (trimmed) by push, comes back from
-- pull and delta; same numbers, so only the id tells them apart.
SELECT public.sync_push_watched_items('[{"content_id":"tmdb:4629","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":" tmdb:4629:tvdb:7497869 "},
                                        {"content_id":"tt0118480","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":"tt0118480:tmdb:62085"},
                                        {"content_id":"tvdb:72449","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":"tvdb:72449:tmdb:62086"},
                                        {"content_id":"tmdb:4629","content_type":"series","season":1,"episode":1,"watched_at":100,"video_id":"tmdb:4629:tmdb:62087"},
                                        {"content_id":"tmdb:4629","content_type":"series","season":1,"episode":2,"watched_at":100,"video_id":"tmdb:4629:imdb:62088"},
                                        {"content_id":"tmdb:4629","content_type":"series","season":1,"episode":3,"watched_at":100,"video_id":"tmdb:4629:tmdb:x"}]'::jsonb, 1);
DO $$
DECLARE
  v_id text;
BEGIN
  FOREACH v_id IN ARRAY ARRAY['tmdb:4629:tvdb:7497869', 'tt0118480:tmdb:62085',
                              'tvdb:72449:tmdb:62086', 'tmdb:4629:tmdb:62087'] LOOP
    IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE video_id = v_id) <> 1 THEN
      RAISE EXCEPTION 'FAIL new_forms_roundtrip: % not kept by push/pull: %', v_id,
        (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 1000)
                     WHERE operation = 'upsert' AND video_id = v_id) THEN
      RAISE EXCEPTION 'FAIL new_forms_roundtrip: % missing in delta', v_id;
    END IF;
  END LOOP;
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1)
        WHERE content_id = 'tmdb:4629' AND season = 1 AND episode IN (2, 3) AND video_id IS NULL) <> 2 THEN
    RAISE EXCEPTION 'FAIL new_forms_roundtrip: another form was kept';
  END IF;
END $$;

-- new_forms_delete: a key with each new form deletes exactly its record and
-- names it in the delete event.
SELECT public.sync_delete_watched_items('[{"content_id":"tmdb:4629","season":1,"episode":1,"video_id":"tmdb:4629:tvdb:7497869"},
                                          {"content_id":"tt0118480","season":1,"episode":1,"video_id":" tt0118480:tmdb:62085 "},
                                          {"content_id":"tvdb:72449","season":1,"episode":1,"video_id":"tvdb:72449:tmdb:62086"}]'::jsonb, 1);
DO $$
DECLARE
  v_id text;
BEGIN
  FOREACH v_id IN ARRAY ARRAY['tmdb:4629:tvdb:7497869', 'tt0118480:tmdb:62085', 'tvdb:72449:tmdb:62086'] LOOP
    IF EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id = v_id) THEN
      RAISE EXCEPTION 'FAIL new_forms_delete: % not deleted', v_id;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM public.sync_pull_watched_items_delta(1, 0, 1000)
                     WHERE operation = 'delete' AND video_id = v_id) THEN
      RAISE EXCEPTION 'FAIL new_forms_delete: delete event without %', v_id;
    END IF;
  END LOOP;
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE video_id = 'tmdb:4629:tmdb:62087') <> 1 THEN
    RAISE EXCEPTION 'FAIL new_forms_delete: deleted another record';
  END IF;
END $$;
SELECT public.sync_delete_watched_items('[{"content_id":"tmdb:4629","season":1,"episode":1,"video_id":"tmdb:4629:tmdb:62087"}]'::jsonb, 1);
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.sync_pull_watched_items(1) WHERE video_id = 'tmdb:4629:tmdb:62087') THEN
    RAISE EXCEPTION 'FAIL new_forms_delete: tmdb:4629:tmdb:62087 not deleted';
  END IF;
END $$;

-- new_forms_progress: a completed progress with a new form marks the
-- episode watched under that id, once.
SELECT public.sync_push_watch_progress('[{"content_id":"tt0118480","content_type":"series","video_id":"tt0118480:tmdb:62090","season":3,"episode":1,"position":5500000,"duration":5800000,"last_watched":1795000000000}]'::jsonb, 1);
SELECT public.sync_push_watch_progress('[{"content_id":"tmdb:4629","content_type":"series","video_id":"tmdb:4629:tvdb:7497870","season":3,"episode":2,"position":5500000,"duration":5800000,"last_watched":1795000000000}]'::jsonb, 1);
SELECT public.sync_push_watch_progress('[{"content_id":"tt0118480","content_type":"series","video_id":"tt0118480:tmdb:62090","season":3,"episode":1,"position":5600000,"duration":5800000,"last_watched":1795000100000}]'::jsonb, 1);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0118480' AND season = 3) <> 1
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE video_id = 'tt0118480:tmdb:62090') <> 1
     OR (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE video_id = 'tmdb:4629:tvdb:7497870') <> 1 THEN
    RAISE EXCEPTION 'FAIL new_forms_progress: %',
      (SELECT jsonb_agg(to_jsonb(w)) FROM public.sync_pull_watched_items(1) w WHERE season = 3);
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "Weitere Folgen-Kennungen"

# 19. Katalog-Reihen (migration 33): tivio.catalog_rows exists with the ten
# builtin rows in order, only tivio_app reaches it, checks hold.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_priv text;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000033') THEN
    RAISE EXCEPTION 'FAIL migration 33 not recorded';
  END IF;
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.catalog_rows', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.catalog_rows', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.catalog_rows', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.catalog_rows', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.catalog_rows';
  END IF;
  IF (SELECT string_agg(id, ',' ORDER BY position) FROM tivio.catalog_rows WHERE builtin) NOT LIKE
     'movie-trending,movie-popular,movie-now-playing,movie-upcoming,movie-top-rated,series-trending,series-popular,series-on-the-air,series-airing-today,series-top-rated%' THEN
    RAISE EXCEPTION 'FAIL builtin catalog rows: %', (SELECT string_agg(id, ',' ORDER BY position) FROM tivio.catalog_rows);
  END IF;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('x', 'movie', 'nonsense', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted an unknown template';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('x', 'episode', 'year', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted an unknown kind';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin) VALUES ('x', 'movie', 'year', '[]', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted non-object params';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('movie-trending', 'movie', 'year', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted a duplicate id';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
END $$;
ROLLBACK;
SQL
ok "Katalog-Reihen"

# 20. Sammlungen (migration 34): both tables exist, only tivio_app reaches
# them, the checks hold and folders go with their collection. (Since
# migration 40 kind and rule are a row's, see 27.)
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_priv text;
  v_table text;
  v_id uuid;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000034') THEN
    RAISE EXCEPTION 'FAIL migration 34 not recorded';
  END IF;
  FOREACH v_table IN ARRAY ARRAY['tivio.central_collections', 'tivio.central_collection_folders'] LOOP
    FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
      IF NOT has_table_privilege('tivio_app', v_table, v_priv) THEN
        RAISE EXCEPTION 'FAIL tivio_app lacks % on %', v_priv, v_table;
      END IF;
    END LOOP;
    IF has_table_privilege('anon', v_table, 'SELECT')
       OR has_table_privilege('authenticated', v_table, 'SELECT') THEN
      RAISE EXCEPTION 'FAIL anon or authenticated may read %', v_table;
    END IF;
  END LOOP;
  BEGIN
    INSERT INTO tivio.central_collections (title, window_start, window_end) VALUES ('X', '1-1', '12-01');
    RAISE EXCEPTION 'FAIL central_collections accepted a malformed window';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collections (title, window_start, window_end) VALUES ('X', '13-45', '12-01');
    RAISE EXCEPTION 'FAIL central_collections accepted month 13';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collections (title, window_start) VALUES ('X', '12-01');
    RAISE EXCEPTION 'FAIL central_collections accepted half a window';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  INSERT INTO tivio.central_collections (title, window_start, window_end) VALUES ('Weihnachten', '12-01', '01-06')
    RETURNING id INTO v_id;
  BEGIN
    INSERT INTO tivio.central_collection_folders (collection_id, title) VALUES (v_id, ' ');
    RAISE EXCEPTION 'FAIL folders accepted a blank title';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  INSERT INTO tivio.central_collection_folders (collection_id, title) VALUES (v_id, 'Filme');
  DELETE FROM tivio.central_collections WHERE id = v_id;
  IF EXISTS (SELECT 1 FROM tivio.central_collection_folders WHERE collection_id = v_id) THEN
    RAISE EXCEPTION 'FAIL folders survived their collection';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Sammlungen"

# 21. Sammlungen verteilen (migration 34): tivio.collections_set_managed and
# tivio.collections_with_managed are SECURITY DEFINER with the fixed
# search_path and only tivio_app may call them; the first replaces the tivio-
# entries in place (else at the front), keeps the other entries and writes
# only on a change, the second lists the profiles holding tivio- entries.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
DECLARE
  v_fn text;
BEGIN
  FOREACH v_fn IN ARRAY ARRAY[
    'tivio.collections_set_managed(uuid,integer,jsonb)',
    'tivio.collections_with_managed()'
  ] LOOP
    IF to_regprocedure(v_fn) IS NULL THEN
      RAISE EXCEPTION 'FAIL % is missing', v_fn;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_proc WHERE oid = to_regprocedure(v_fn) AND prosecdef
                     AND proconfig = ARRAY['search_path=pg_catalog, public, auth, extensions, pg_temp']) THEN
      RAISE EXCEPTION 'FAIL % is not SECURITY DEFINER with the fixed search_path', v_fn;
    END IF;
    IF NOT has_function_privilege('tivio_app', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL tivio_app may not call %', v_fn;
    END IF;
    IF has_function_privilege('anon', v_fn, 'EXECUTE')
       OR has_function_privilege('authenticated', v_fn, 'EXECUTE') THEN
      RAISE EXCEPTION 'FAIL anon or authenticated may call %', v_fn;
    END IF;
  END LOOP;
END $$;

INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 'tivio-c1@example.test');
INSERT INTO public.collections (user_id, profile_id, collections_json, updated_at) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 1,
   '[{"id":"a"},{"id":"tivio-old"},{"id":"b"},{"id":"tivio-old2"}]', '2020-01-01T00:00:00Z');

INSERT INTO public.collections (user_id, profile_id, collections_json) VALUES
  ('00000000-0000-0000-0000-0000000000c1', 2, '[{"id":"mine"}]');

SET LOCAL ROLE tivio_app;
DO $$
BEGIN
  IF (SELECT string_agg(profile_id::text, ' ' ORDER BY profile_id) FROM tivio.collections_with_managed()
       WHERE user_id = '00000000-0000-0000-0000-0000000000c1') IS DISTINCT FROM '1' THEN
    RAISE EXCEPTION 'FAIL collections_with_managed does not list exactly the profile with tivio- entries';
  END IF;
  IF NOT tivio.collections_set_managed('00000000-0000-0000-0000-0000000000c1', 1,
       '[{"id":"tivio-x"},{"id":"tivio-y"}]') THEN
    RAISE EXCEPTION 'FAIL collections_set_managed did not report its write';
  END IF;
  IF tivio.collections_set_managed('00000000-0000-0000-0000-0000000000c1', 1,
       '[{"id":"tivio-x"},{"id":"tivio-y"}]') THEN
    RAISE EXCEPTION 'FAIL collections_set_managed wrote an unchanged list';
  END IF;
  IF tivio.collections_set_managed('00000000-0000-0000-0000-0000000000c1', 3, '[]') THEN
    RAISE EXCEPTION 'FAIL collections_set_managed created a row for nothing';
  END IF;
  BEGIN
    PERFORM tivio.collections_set_managed('00000000-0000-0000-0000-0000000000c1', 1, '[{"id":"mine"}]');
    RAISE EXCEPTION 'FAIL collections_set_managed accepted an entry without the tivio- id';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;
  BEGIN
    PERFORM tivio.collections_set_managed('00000000-0000-0000-0000-0000000000c1', 7, '[]');
    RAISE EXCEPTION 'FAIL collections_set_managed accepted profile 7';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;
END $$;
RESET ROLE;

DO $$
BEGIN
  IF (SELECT collections_json FROM public.collections
       WHERE user_id = '00000000-0000-0000-0000-0000000000c1' AND profile_id = 1)
     <> '[{"id":"a"},{"id":"tivio-x"},{"id":"tivio-y"},{"id":"b"}]' THEN
    RAISE EXCEPTION 'FAIL collections_set_managed did not replace the tivio- entries in place';
  END IF;
  IF (SELECT updated_at FROM public.collections
       WHERE user_id = '00000000-0000-0000-0000-0000000000c1' AND profile_id = 1)
     = '2020-01-01T00:00:00Z' THEN
    RAISE EXCEPTION 'FAIL collections_set_managed did not move updated_at';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Sammlungen verteilen"

# 22. Nur das Tivio-Add-on (migrations 35 and 36): while Tivio serves its
#     infos and with them its catalogs (serve_series_meta on), an app
#     (authenticated) sees only the managed Tivio row; its writes change
#     nothing and raise nothing (sync_push_addons returns, REST inserts are
#     dropped, updates and deletes find no row), so no other add-on can
#     come back. Otherwise the apps read and write as before. (Deleting the
#     other rows when Root switches "Infos liefern" on is the service's
#     job, tests/web_addons_only_tivio.rs; migration 36's own deletion is
#     section 23.) tivio_app is not affected; other
#     roles insert without errors. authenticated reaches only the helper in
#     schema tivio_rls and nothing in schema tivio. "Add-ons von Profil 1
#     nutzen" stays false. A backup restore keeps Tivio's managed rows and
#     per-profile rows (also with the rule on).
psql_admin -q >/dev/null <<'SQL'
BEGIN;
DO $$
BEGIN
  IF (SELECT count(*) FROM pg_policies WHERE schemaname = 'public' AND tablename = 'addons'
        AND permissive = 'RESTRICTIVE' AND roles = '{authenticated}') <> 4 THEN
    RAISE EXCEPTION 'FAIL expected four restrictive policies for authenticated on public.addons';
  END IF;
  IF NOT (SELECT provolatile = 's' AND prosecdef
            AND proconfig::text LIKE '%search_path=%'
            FROM pg_proc WHERE oid = 'tivio.only_tivio_addon()'::regprocedure) THEN
    RAISE EXCEPTION 'FAIL tivio.only_tivio_addon() is not STABLE SECURITY DEFINER with a fixed search_path';
  END IF;
  IF has_schema_privilege('authenticated', 'tivio', 'USAGE')
     OR has_schema_privilege('anon', 'tivio_rls', 'USAGE') THEN
    RAISE EXCEPTION 'FAIL schema tivio open to authenticated or tivio_rls to anon';
  END IF;
  IF EXISTS (SELECT 1 FROM pg_proc p WHERE p.pronamespace = 'tivio'::regnamespace
               AND has_function_privilege('authenticated', p.oid, 'EXECUTE')) THEN
    RAISE EXCEPTION 'FAIL authenticated may execute a function in schema tivio';
  END IF;
  IF (SELECT string_agg(p.proname, ' ' ORDER BY p.proname) FROM pg_proc p
       WHERE p.pronamespace = 'tivio_rls'::regnamespace)
     IS DISTINCT FROM 'only_tivio_addon' THEN
    RAISE EXCEPTION 'FAIL schema tivio_rls holds more than only_tivio_addon';
  END IF;
  IF NOT has_function_privilege('authenticated', 'tivio_rls.only_tivio_addon()', 'EXECUTE')
     OR has_function_privilege('anon', 'tivio_rls.only_tivio_addon()', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL tivio_rls.only_tivio_addon() grants';
  END IF;
  IF NOT (SELECT prosecdef FROM pg_proc WHERE oid = 'tivio.drop_app_addon_insert()'::regprocedure) THEN
    RAISE EXCEPTION 'FAIL tivio.drop_app_addon_insert() is not SECURITY DEFINER';
  END IF;
  IF NOT ((SELECT proconfig FROM pg_proc
            WHERE oid = 'public.sync_restore_account_backup(jsonb,text)'::regprocedure)
           @> ARRAY['tivio.restore_keeps_tivio=on']) THEN
    RAISE EXCEPTION 'FAIL sync_restore_account_backup does not keep Tivio''s rows';
  END IF;
  IF EXISTS (SELECT 1 FROM pg_class c WHERE c.relnamespace = 'tivio'::regnamespace
               AND c.relkind IN ('r', 'v', 'm', 'S', 'p')
               AND has_table_privilege('authenticated', c.oid, 'SELECT,INSERT,UPDATE,DELETE')) THEN
    RAISE EXCEPTION 'FAIL authenticated has a privilege on a table in schema tivio';
  END IF;
END $$;

DELETE FROM tivio.tivio_settings WHERE name = 'serve_series_meta';
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000d5', 'tivio-d5@example.test');
-- Without the default add-ons the new account got.
DELETE FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5';
INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order, managed_by) VALUES
  ('00000000-0000-0000-0000-0000000000d5', 1, 'https://tivio/addon/k/manifest.json', 'Tivio', true, 0, 'tivio'),
  ('00000000-0000-0000-0000-0000000000d5', 1, 'https://cinemeta/manifest.json', 'Cinemeta', true, 1, NULL),
  ('00000000-0000-0000-0000-0000000000d5', 1, 'https://other/manifest.json', 'Other', true, 2, NULL);

CREATE FUNCTION pg_temp.app_sees() RETURNS text
LANGUAGE sql AS $$
  SELECT coalesce(string_agg(name, ' ' ORDER BY sort_order), '') FROM public.addons
   WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_id = 1
$$;
GRANT EXECUTE ON FUNCTION pg_temp.app_sees() TO authenticated;

SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000d5', true);

-- "Add-ons von Profil 1 nutzen" stays false, whoever writes it.
INSERT INTO public.profiles (user_id, profile_index, name, uses_primary_addons)
VALUES ('00000000-0000-0000-0000-0000000000d5', 2, 'Zwei', true);
UPDATE public.profiles SET uses_primary_addons = true
 WHERE user_id = '00000000-0000-0000-0000-0000000000d5';
-- Without the default add-ons the new profile got.
DELETE FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_id = 2;
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.profiles WHERE uses_primary_addons) THEN
    RAISE EXCEPTION 'FAIL uses_primary_addons became true';
  END IF;
END $$;

-- Rule off: other roles insert as before (the trigger needs no rights).
SET LOCAL ROLE service_role;
INSERT INTO public.addons (user_id, profile_id, url, name, sort_order)
VALUES ('00000000-0000-0000-0000-0000000000d5', 5, 'https://sr/manifest.json', 'SR', 0);
RESET ROLE;
SET LOCAL ROLE postgres;
INSERT INTO public.addons (user_id, profile_id, url, name, sort_order)
VALUES ('00000000-0000-0000-0000-0000000000d5', 5, 'https://pg/manifest.json', 'PG', 1);
RESET ROLE;
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 5
        AND user_id = '00000000-0000-0000-0000-0000000000d5') <> 2 THEN
    RAISE EXCEPTION 'FAIL rule off: service_role or postgres insert missing';
  END IF;
  DELETE FROM public.addons WHERE profile_id = 5 AND user_id = '00000000-0000-0000-0000-0000000000d5';
END $$;

-- No switch row: the app sees all rows.
SET LOCAL ROLE authenticated;
DO $$
BEGIN
  IF tivio_rls.only_tivio_addon() THEN
    RAISE EXCEPTION 'FAIL only_tivio_addon() is on without the switch';
  END IF;
  IF pg_temp.app_sees() <> 'Tivio Cinemeta Other' THEN
    RAISE EXCEPTION 'FAIL rule off: app sees %', pg_temp.app_sees();
  END IF;
END $$;
RESET ROLE;

-- The former switch "Kataloge und Suche liefern" alone does nothing.
INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_catalogs', 'true');
SET LOCAL ROLE authenticated;
DO $$
BEGIN
  IF pg_temp.app_sees() <> 'Tivio Cinemeta Other' THEN
    RAISE EXCEPTION 'FAIL serve_catalogs without infos: app sees %', pg_temp.app_sees();
  END IF;
END $$;
RESET ROLE;
DELETE FROM tivio.tivio_settings WHERE name = 'serve_catalogs';

-- "Infos liefern" on: only the Tivio row; writes change nothing and raise
-- nothing.
INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_series_meta', 'true');
SET LOCAL ROLE authenticated;
DO $$
DECLARE
  n integer;
BEGIN
  IF NOT tivio_rls.only_tivio_addon() THEN
    RAISE EXCEPTION 'FAIL only_tivio_addon() is off with Infos liefern on';
  END IF;
  IF pg_temp.app_sees() <> 'Tivio' THEN
    RAISE EXCEPTION 'FAIL rule on: app sees %', pg_temp.app_sees();
  END IF;

  -- The app pushes its (filtered) list: success, nothing changes.
  PERFORM public.sync_push_addons('[{"url":"https://tivio/addon/k/manifest.json","name":"Tivio"}]'::jsonb, 1);
  PERFORM public.sync_push_addons('[{"url":"https://neu/manifest.json","name":"Neu"}]'::jsonb, 1, 'client-x');

  -- Direct REST writes: no error, no effect.
  INSERT INTO public.addons (user_id, profile_id, url, name)
  VALUES ('00000000-0000-0000-0000-0000000000d5', 1, 'https://direkt/manifest.json', 'Direkt');
  INSERT INTO public.addons (user_id, profile_id, url, name, managed_by)
  VALUES ('00000000-0000-0000-0000-0000000000d5', 1, 'https://falsch/manifest.json', 'Falsch', 'tivio');
  UPDATE public.addons SET name = 'Umbenannt' WHERE user_id = '00000000-0000-0000-0000-0000000000d5';
  GET DIAGNOSTICS n = ROW_COUNT;
  IF n <> 0 THEN
    RAISE EXCEPTION 'FAIL rule on: an app update changed % rows', n;
  END IF;
  DELETE FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5';
  GET DIAGNOSTICS n = ROW_COUNT;
  IF n <> 0 THEN
    RAISE EXCEPTION 'FAIL rule on: an app delete removed % rows', n;
  END IF;
END $$;
RESET ROLE;

DO $$
BEGIN
  IF (SELECT string_agg(name || ':' || sort_order, ' ' ORDER BY sort_order) FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-0000000000d5')
     <> 'Tivio:0 Cinemeta:1 Other:2' THEN
    RAISE EXCEPTION 'FAIL rule on: the stored rows changed';
  END IF;
  IF EXISTS (SELECT 1 FROM public.sync_push_audit_logs
              WHERE user_id = '00000000-0000-0000-0000-0000000000d5') THEN
    RAISE EXCEPTION 'FAIL rule on: sync_push_addons wrote an audit row';
  END IF;
END $$;

-- A new account or profile (SECURITY DEFINER triggers) gets no default
-- add-ons.
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000d6', 'tivio-d6@example.test');
INSERT INTO public.profiles (user_id, profile_index, name)
VALUES ('00000000-0000-0000-0000-0000000000d5', 4, 'Neu');
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.addons
              WHERE user_id = '00000000-0000-0000-0000-0000000000d6'
                 OR (user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_id = 4)) THEN
    RAISE EXCEPTION 'FAIL rule on: a new account or profile got default add-ons';
  END IF;
END $$;

-- Rule on: other roles insert without an error; another add-on is dropped.
SET LOCAL ROLE service_role;
INSERT INTO public.addons (user_id, profile_id, url, name, sort_order)
VALUES ('00000000-0000-0000-0000-0000000000d5', 5, 'https://sr/manifest.json', 'SR', 0);
RESET ROLE;
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.addons WHERE url = 'https://sr/manifest.json') THEN
    RAISE EXCEPTION 'FAIL rule on: a service_role insert brought another add-on back';
  END IF;
END $$;

-- tivio_app is not filtered and still writes.
SET LOCAL ROLE tivio_app;
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5') <> 3 THEN
    RAISE EXCEPTION 'FAIL rule on: tivio_app does not see all rows';
  END IF;
  INSERT INTO public.addons (user_id, profile_id, url, name, sort_order)
  VALUES ('00000000-0000-0000-0000-0000000000d5', 2, 'https://tivio-app/manifest.json', 'TivioApp', 0);
  IF NOT FOUND THEN
    RAISE EXCEPTION 'FAIL rule on: tivio_app cannot insert';
  END IF;
  DELETE FROM public.addons WHERE url = 'https://tivio-app/manifest.json';
  UPDATE public.addons SET name = 'Tivio' WHERE user_id = '00000000-0000-0000-0000-0000000000d5'
     AND managed_by = 'tivio';
  IF NOT FOUND THEN
    RAISE EXCEPTION 'FAIL rule on: tivio_app cannot update the managed row';
  END IF;
END $$;
RESET ROLE;

-- "Infos liefern" off again: every row is back and the app's writes work as before.
UPDATE tivio.tivio_settings SET value = 'false' WHERE name = 'serve_series_meta';
SET LOCAL ROLE authenticated;
DO $$
BEGIN
  IF pg_temp.app_sees() <> 'Tivio Cinemeta Other' THEN
    RAISE EXCEPTION 'FAIL rule off again: app sees %', pg_temp.app_sees();
  END IF;
  PERFORM public.sync_push_addons('[{"url":"https://cinemeta/manifest.json","name":"Cinemeta"}]'::jsonb, 1);
  IF pg_temp.app_sees() <> 'Tivio Cinemeta' THEN
    RAISE EXCEPTION 'FAIL rule off again: push did not apply, app sees %', pg_temp.app_sees();
  END IF;
  INSERT INTO public.addons (user_id, profile_id, url, name, sort_order)
  VALUES ('00000000-0000-0000-0000-0000000000d5', 1, 'https://direkt/manifest.json', 'Direkt', 5);
  IF pg_temp.app_sees() <> 'Tivio Cinemeta Direkt' THEN
    RAISE EXCEPTION 'FAIL rule off again: direct insert did not apply, app sees %', pg_temp.app_sees();
  END IF;
END $$;
RESET ROLE;

UPDATE tivio.tivio_settings SET value = 'true' WHERE name = 'serve_series_meta';
-- A backup restore with the rule on keeps the managed row, the add-on key
-- and the request right of a profile the backup has; the backup's other
-- add-ons stay out. Profile 2 is in the backup (created above).
INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash)
VALUES ('00000000-0000-0000-0000-0000000000d5', 1, 'hash-d5-1');
INSERT INTO tivio.profile_request_rights (user_id, profile_index)
VALUES ('00000000-0000-0000-0000-0000000000d5', 2);
SET LOCAL ROLE authenticated;
DO $$
DECLARE
  v_backup jsonb;
BEGIN
  v_backup := public.sync_export_account_backup();
  v_backup := jsonb_set(v_backup, '{data,addons}', (v_backup->'data'->'addons')
    || '[{"profile_id":1,"url":"https://aus-sicherung/manifest.json","name":"Sicherung","sort_order":5}]');
  PERFORM public.sync_restore_account_backup(v_backup, 'replace');
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT string_agg(name, ' ' ORDER BY sort_order) FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-0000000000d5') IS DISTINCT FROM 'Tivio' THEN
    RAISE EXCEPTION 'FAIL restore with the rule on: %', (SELECT string_agg(name || ':' || coalesce(managed_by, '-'), ' ')
      FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5');
  END IF;
  IF NOT EXISTS (SELECT 1 FROM tivio.profile_addon_keys WHERE key_hash = 'hash-d5-1')
     OR NOT EXISTS (SELECT 1 FROM tivio.profile_request_rights
                     WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_index = 2) THEN
    RAISE EXCEPTION 'FAIL restore lost Tivio''s per-profile rows';
  END IF;
END $$;

-- A restore with the rule off brings the backup's add-ons back, next to the
-- kept managed row (no conflict with the backup's copy of its URL), Tivio
-- first; a profile the backup lacks loses Tivio's rows.
UPDATE tivio.tivio_settings SET value = 'false' WHERE name = 'serve_series_meta';
INSERT INTO tivio.profile_request_rights (user_id, profile_index)
VALUES ('00000000-0000-0000-0000-0000000000d5', 3);
SET LOCAL ROLE authenticated;
DO $$
DECLARE
  v_backup jsonb;
BEGIN
  v_backup := public.sync_export_account_backup();
  v_backup := jsonb_set(v_backup, '{data,addons}', (v_backup->'data'->'addons')
    || '[{"profile_id":1,"url":"https://aus-sicherung/manifest.json","name":"Sicherung","sort_order":0}]');
  PERFORM public.sync_restore_account_backup(v_backup, 'replace');
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT string_agg(name || ':' || coalesce(managed_by, '-') || ':' || sort_order, ' ' ORDER BY sort_order)
        FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5')
     IS DISTINCT FROM 'Tivio:tivio:0 Sicherung:-:1' THEN
    RAISE EXCEPTION 'FAIL restore with the rule off: %', (SELECT string_agg(name || ':' || coalesce(managed_by, '-') || ':' || sort_order, ' ')
      FROM public.addons WHERE user_id = '00000000-0000-0000-0000-0000000000d5');
  END IF;
  IF EXISTS (SELECT 1 FROM tivio.profile_request_rights
              WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_index = 3) THEN
    RAISE EXCEPTION 'FAIL restore kept Tivio''s rows of a profile the backup lacks';
  END IF;
  DELETE FROM public.addons WHERE url = 'https://aus-sicherung/manifest.json';
END $$;
-- Outside a restore, deleting a profile still removes Tivio's rows of it.
DELETE FROM public.profiles
 WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_index = 2;
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.profile_request_rights
              WHERE user_id = '00000000-0000-0000-0000-0000000000d5' AND profile_index = 2) THEN
    RAISE EXCEPTION 'FAIL deleting a profile kept Tivio''s rows of it';
  END IF;
END $$;
ROLLBACK;
SQL
ok "Nur das Tivio-Add-on"

# 23. Kataloge immer mit "Infos liefern" (migration 36), run again inside
#     a rolled-back transaction: the stored serve_catalogs row goes either
#     way. With "Infos liefern" off it deletes no add-on and writes no audit
#     entry; with it on it deletes every add-on row that is not Tivio's own
#     (every account and profile), keeps Tivio's rows and writes one audit
#     entry (actor Root, addons_deleted); a further run changes nothing.
MIGRATION_36="$ROOT/database/migrations/00000000000036_teil_c_catalogs_always.sql"
migration_36_body() { sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_36"; }
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
DELETE FROM tivio.tivio_settings WHERE name IN ('serve_series_meta', 'serve_catalogs');
INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_catalogs', 'true');
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 'tivio-e1@example.test'),
  ('00000000-0000-0000-0000-0000000000e2', 'tivio-e2@example.test');
INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order, managed_by) VALUES
  ('00000000-0000-0000-0000-0000000000e1', 1, 'https://tivio/addon/e1/manifest.json', 'Tivio', true, 0, 'tivio'),
  ('00000000-0000-0000-0000-0000000000e1', 1, 'https://e1-other/manifest.json', 'Other', true, 1, NULL),
  ('00000000-0000-0000-0000-0000000000e1', 3, 'https://e1-three/manifest.json', 'Three', true, 0, NULL),
  ('00000000-0000-0000-0000-0000000000e2', 2, 'https://e2-two/manifest.json', 'Two', true, 0, 'someone-else');
CREATE TEMP TABLE m36 (foreign_rows bigint, audits bigint) ON COMMIT DROP;
INSERT INTO m36 SELECT
  (SELECT count(*) FROM public.addons WHERE managed_by IS DISTINCT FROM 'tivio'),
  (SELECT count(*) FROM tivio.audit_log);
SQL
migration_36_body
cat <<'SQL'
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM tivio.tivio_settings WHERE name = 'serve_catalogs') THEN
    RAISE EXCEPTION 'FAIL migration 36 kept the serve_catalogs row';
  END IF;
  IF tivio.only_tivio_addon() THEN
    RAISE EXCEPTION 'FAIL migration 36: rule on with "Infos liefern" off';
  END IF;
  IF (SELECT count(*) FROM public.addons WHERE managed_by IS DISTINCT FROM 'tivio')
     <> (SELECT foreign_rows FROM m36) THEN
    RAISE EXCEPTION 'FAIL migration 36 deleted add-ons with "Infos liefern" off';
  END IF;
  IF (SELECT count(*) FROM tivio.audit_log) <> (SELECT audits FROM m36) THEN
    RAISE EXCEPTION 'FAIL migration 36 wrote an audit entry with "Infos liefern" off';
  END IF;
END $$;
INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_series_meta', 'true');
SQL
migration_36_body
cat <<'SQL'
DO $$
DECLARE
  v_entry jsonb;
BEGIN
  IF NOT tivio.only_tivio_addon() THEN
    RAISE EXCEPTION 'FAIL migration 36: rule off with "Infos liefern" on';
  END IF;
  IF EXISTS (SELECT 1 FROM public.addons WHERE managed_by IS DISTINCT FROM 'tivio') THEN
    RAISE EXCEPTION 'FAIL migration 36 kept another add-on with "Infos liefern" on';
  END IF;
  IF (SELECT string_agg(name, ' ') FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1') IS DISTINCT FROM 'Tivio' THEN
    RAISE EXCEPTION 'FAIL migration 36 removed Tivio''s row';
  END IF;
  IF (SELECT count(*) FROM tivio.audit_log) <> (SELECT audits FROM m36) + 1 THEN
    RAISE EXCEPTION 'FAIL migration 36 did not write one audit entry';
  END IF;
  SELECT to_jsonb(l) INTO v_entry FROM tivio.audit_log l ORDER BY id DESC LIMIT 1;
  IF v_entry->>'actor_kind' <> 'root' OR v_entry->>'action' <> 'integrations.update'
     OR (v_entry->'details'->>'addons_deleted')::bigint <> (SELECT foreign_rows FROM m36) THEN
    RAISE EXCEPTION 'FAIL migration 36 audit entry: %', v_entry;
  END IF;
END $$;
SQL
migration_36_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio.audit_log) <> (SELECT audits FROM m36) + 1 THEN
    RAISE EXCEPTION 'FAIL migration 36 run again wrote another audit entry';
  END IF;
  IF (SELECT count(*) FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-0000000000e1') <> 1 THEN
    RAISE EXCEPTION 'FAIL migration 36 run again changed the rows';
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Kataloge immer mit Infos liefern (migration 36)"
ok "Kataloge immer mit Infos liefern (migration 36)"

# 24. Klarer Schnitt Tivio statt Nuvio (migration 37): only the Tivio apps
#     register a session ('Tivio Mobile' new, 'Nuvio TV' refused with
#     'Unsupported Tivio client', the table's CHECK too), session ids start
#     with 'tivio-session-'; a new account and a new profile get no
#     add-on; the default catalog setting and its function are gone; the
#     export writes 'tivio_account_backup' and the restore takes it and
#     Nuvio's 'nuvio_account_backup', nothing else. Then migration 37 runs
#     again inside the rolled-back transaction on rows with the old names:
#     'Nuvio X' becomes 'Tivio X', 'nuvio-session-' becomes 'tivio-session-'.
#     auth.sessions and auth.jwt() are completed as in section 10.
MIGRATION_37="$ROOT/database/migrations/00000000000037_tivio_cut.sql"
migration_37_body() { sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_37"; }
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
ALTER TABLE auth.sessions
  ADD COLUMN IF NOT EXISTS user_id uuid,
  ADD COLUMN IF NOT EXISTS created_at timestamptz DEFAULT now(),
  ADD COLUMN IF NOT EXISTS updated_at timestamptz DEFAULT now(),
  ADD COLUMN IF NOT EXISTS refreshed_at timestamp,
  ADD COLUMN IF NOT EXISTS not_after timestamptz,
  ADD COLUMN IF NOT EXISTS user_agent text;
DO $$
BEGIN
  IF to_regprocedure('auth.jwt()') IS NULL THEN
    CREATE FUNCTION auth.jwt() RETURNS jsonb LANGUAGE sql STABLE
      AS $f$ select nullif(current_setting('request.jwt.claims', true), '')::jsonb $f$;
    GRANT EXECUTE ON FUNCTION auth.jwt() TO PUBLIC;
  END IF;
END $$;

-- No default add-ons, no default catalog.
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-000000003701', 'tivio-cut@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name, uses_primary_addons) VALUES
  ('00000000-0000-0000-0000-000000003701', 1, 1, 'Haupt', true),
  ('00000000-0000-0000-0000-000000003701', 2, 2, 'Eigene', false);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons
       WHERE user_id = '00000000-0000-0000-0000-000000003701') <> 0 THEN
    RAISE EXCEPTION 'FAIL a new account or profile got add-ons: %',
      (SELECT jsonb_agg(name) FROM public.addons
        WHERE user_id = '00000000-0000-0000-0000-000000003701');
  END IF;
  IF EXISTS (SELECT 1 FROM pg_trigger
              WHERE tgname IN ('on_auth_user_created_addons', 'on_profile_created_addons'))
     OR to_regprocedure('public.handle_new_user_default_addons()') IS NOT NULL
     OR to_regprocedure('public.handle_new_profile_default_addons()') IS NOT NULL
     OR to_regprocedure('public.tivio_default_catalog_url()') IS NOT NULL
     OR EXISTS (SELECT 1 FROM tivio_private.instance_settings WHERE key = 'default_catalog_url') THEN
    RAISE EXCEPTION 'FAIL the default add-on triggers or the default catalog setting still exist';
  END IF;
END $$;

-- Sessions: the four Tivio names, nothing else.
INSERT INTO auth.sessions (id, user_id) VALUES
  ('00000000-0000-0000-0000-0000000037f1', '00000000-0000-0000-0000-000000003701'),
  ('00000000-0000-0000-0000-0000000037f2', '00000000-0000-0000-0000-000000003701');
SET LOCAL ROLE authenticated;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-000000003701', true),
       set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-000000003701","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000037f1"}', true);
SELECT public.register_current_session('Tivio Mobile', '1.0', 'iOS 26', 'iPhone');
SELECT set_config('request.jwt.claims', '{"sub":"00000000-0000-0000-0000-000000003701","role":"authenticated","session_id":"00000000-0000-0000-0000-0000000037f2"}', true);
SELECT public.register_current_device('tivio-tv-installation-0001', 'Tivio TV', '1.0', 'tvOS 26', 'Wohnzimmer');
DO $$
DECLARE
  v_name text;
  v_message text;
BEGIN
  FOREACH v_name IN ARRAY ARRAY['Nuvio TV', 'Nuvio Mobile', 'Nuvio Web', 'Nuvio Desktop'] LOOP
    BEGIN
      PERFORM public.register_current_session(v_name, '1', 'Android', 'x');
      RAISE EXCEPTION 'FAIL register_current_session accepted %', v_name;
    EXCEPTION WHEN invalid_parameter_value THEN
      GET STACKED DIAGNOSTICS v_message = MESSAGE_TEXT;
      IF v_message <> 'Unsupported Tivio client' THEN
        RAISE EXCEPTION 'FAIL refusal of % says %', v_name, v_message;
      END IF;
    END;
  END LOOP;
  IF (SELECT string_agg(client_name, ',' ORDER BY client_name) FROM public.list_my_sessions())
     IS DISTINCT FROM 'Tivio Mobile,Tivio TV' THEN
    RAISE EXCEPTION 'FAIL list_my_sessions lists %',
      (SELECT string_agg(client_name, ',') FROM public.list_my_sessions());
  END IF;
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT installation_id FROM public.user_session_devices
       WHERE session_id = '00000000-0000-0000-0000-0000000037f1')
     IS DISTINCT FROM 'tivio-session-000000000000000000000000000037f1' THEN
    RAISE EXCEPTION 'FAIL register_current_session installation id %',
      (SELECT installation_id FROM public.user_session_devices
        WHERE session_id = '00000000-0000-0000-0000-0000000037f1');
  END IF;
  BEGIN
    UPDATE public.user_session_devices SET client_name = 'Nuvio TV'
     WHERE session_id = '00000000-0000-0000-0000-0000000037f2';
    RAISE EXCEPTION 'FAIL the table accepts the client name Nuvio TV';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;

-- Account backup: Tivio's format out, both formats in.
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-000000003701', true);
SET LOCAL ROLE authenticated;
SELECT public.sync_push_watched_items('[{"content_id":"tt0903747","content_type":"series","season":1,"episode":1,"watched_at":5}]'::jsonb, 1);
DO $$
DECLARE
  v_backup jsonb;
  v_format text;
BEGIN
  v_backup := public.sync_export_account_backup();
  IF v_backup->>'format' IS DISTINCT FROM 'tivio_account_backup' OR (v_backup->>'version')::int <> 1 THEN
    RAISE EXCEPTION 'FAIL export format % version %', v_backup->>'format', v_backup->>'version';
  END IF;
  FOREACH v_format IN ARRAY ARRAY['tivio_account_backup', 'nuvio_account_backup'] LOOP
    PERFORM public.sync_restore_account_backup(jsonb_set(v_backup, '{format}', to_jsonb(v_format)), 'replace');
    IF (SELECT count(*) FROM public.sync_pull_watched_items(1) WHERE content_id = 'tt0903747') <> 1 THEN
      RAISE EXCEPTION 'FAIL restore of a % backup lost the watched item', v_format;
    END IF;
  END LOOP;
  BEGIN
    PERFORM public.sync_restore_account_backup(jsonb_set(v_backup, '{format}', '"other_backup"'), 'replace');
    RAISE EXCEPTION 'FAIL restore accepted the format other_backup';
  EXCEPTION WHEN invalid_parameter_value THEN NULL;
  END;
END $$;
RESET ROLE;

-- Migration 37 again, on rows with the old names (the CHECK of migration 23
-- put back for the seed).
ALTER TABLE public.user_session_devices DROP CONSTRAINT user_session_devices_official_client;
UPDATE public.user_session_devices SET client_name = 'Nuvio Mobile',
       installation_id = 'nuvio-session-000000000000000000000000000037f1'
 WHERE session_id = '00000000-0000-0000-0000-0000000037f1';
UPDATE public.user_session_devices SET client_name = 'Nuvio TV'
 WHERE session_id = '00000000-0000-0000-0000-0000000037f2';
ALTER TABLE public.user_session_devices ADD CONSTRAINT user_session_devices_official_client
  CHECK (client_name = ANY (ARRAY['Nuvio Web', 'Nuvio Mobile', 'Nuvio TV', 'Nuvio Desktop', 'Tivio Web', 'Tivio TV']));
SQL
migration_37_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT string_agg(client_name || '|' || installation_id, ',' ORDER BY client_name)
        FROM public.user_session_devices
       WHERE user_id = '00000000-0000-0000-0000-000000003701')
     IS DISTINCT FROM 'Tivio Mobile|tivio-session-000000000000000000000000000037f1,Tivio TV|tivio-tv-installation-0001' THEN
    RAISE EXCEPTION 'FAIL migration 37 renamed the rows to %',
      (SELECT string_agg(client_name || '|' || installation_id, ',')
         FROM public.user_session_devices
        WHERE user_id = '00000000-0000-0000-0000-000000003701');
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Klarer Schnitt Tivio statt Nuvio (migration 37)"
ok "Klarer Schnitt Tivio statt Nuvio (migration 37)"

# 25. Startseite (migration 38): rows and folders have source and filters,
#     kind also 'mixed', template also 'list' (only with a list source), the
#     checks hold; tivio.title_ratings and
#     tivio.title_facts exist and only tivio_app reaches them. Every builtin
#     row's source is the TMDB source of its template and params. Then
#     migration 38 runs again inside the rolled-back transaction: a row and
#     a folder without source (written by an older service) get the source
#     of their template/params resp. rule and no filters, a stored list
#     source stays, and a further run changes nothing.
# The folders as before migration 40 (with the values that are a row's
# since then), so migrations 38 and 39 can run again below.
FOLDERS_BEFORE_40=$(cat <<'SQL'
ALTER TABLE tivio.central_collection_folders
    ADD COLUMN kind text NOT NULL DEFAULT 'movie'
        CONSTRAINT central_collection_folders_kind_check CHECK (kind IN ('movie', 'series', 'mixed')),
    ADD COLUMN rule jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(rule) = 'object'),
    ADD COLUMN include text[] NOT NULL DEFAULT '{}',
    ADD COLUMN exclude text[] NOT NULL DEFAULT '{}',
    ADD COLUMN source jsonb
        CONSTRAINT central_collection_folders_source_check CHECK (
            source IS NULL OR (jsonb_typeof(source) = 'object' AND source->>'type' IN ('tmdb', 'list'))),
    ADD COLUMN filters jsonb NOT NULL DEFAULT '{}'::jsonb
        CONSTRAINT central_collection_folders_filters_check CHECK (jsonb_typeof(filters) = 'object');
ALTER TABLE tivio.central_collection_folders ALTER COLUMN kind DROP DEFAULT, ALTER COLUMN rule DROP DEFAULT;
SQL
)

MIGRATION_38="$ROOT/database/migrations/00000000000038_startseite.sql"
migration_38_body() { sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_38"; }
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
SQL
echo "$FOLDERS_BEFORE_40"
cat <<'SQL'
DO $$
DECLARE
  v_priv text;
  v_table text;
  v_id uuid;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000038') THEN
    RAISE EXCEPTION 'FAIL migration 38 not recorded';
  END IF;
  FOREACH v_table IN ARRAY ARRAY['tivio.title_ratings', 'tivio.title_facts'] LOOP
    FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
      IF NOT has_table_privilege('tivio_app', v_table, v_priv) THEN
        RAISE EXCEPTION 'FAIL tivio_app lacks % on %', v_priv, v_table;
      END IF;
    END LOOP;
    IF has_table_privilege('anon', v_table, 'SELECT')
       OR has_table_privilege('authenticated', v_table, 'SELECT') THEN
      RAISE EXCEPTION 'FAIL anon or authenticated may read %', v_table;
    END IF;
  END LOOP;
  IF EXISTS (SELECT 1 FROM tivio.catalog_rows
              WHERE builtin
                AND source IS DISTINCT FROM jsonb_build_object('type', 'tmdb', 'template', template, 'params', params)) THEN
    RAISE EXCEPTION 'FAIL builtin rows with another source: %',
      (SELECT string_agg(id || '=' || coalesce(source::text, 'NULL'), ', ')
         FROM tivio.catalog_rows WHERE builtin);
  END IF;
  INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, source)
  VALUES ('m38-mixed', 'mixed', 'list', 'Gemischt', 99, false,
          '{"type": "list", "provider": "trakt", "id": "u/x", "url": "https://trakt.tv/users/u/lists/x", "name": "X"}');
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('m38-x', 'movie', 'list', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted the template list without a source';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, source) VALUES ('m38-x', 'movie', 'list', 'X', 99, false, '{"type": "tmdb", "template": "popular", "params": {}}');
    RAISE EXCEPTION 'FAIL catalog_rows accepted the template list with a TMDB source';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('m38-x', 'movie', 'nonsense', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted an unknown template';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    UPDATE tivio.catalog_rows SET source = NULL WHERE id = 'm38-mixed';
    RAISE EXCEPTION 'FAIL catalog_rows let a list row lose its source';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES ('m38-x', 'episode', 'popular', 'X', 99, false);
    RAISE EXCEPTION 'FAIL catalog_rows accepted an unknown kind';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, source) VALUES ('m38-x', 'movie', 'popular', 'X', 99, false, '{"type": "addon"}');
    RAISE EXCEPTION 'FAIL catalog_rows accepted an unknown source type';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, source) VALUES ('m38-x', 'movie', 'popular', 'X', 99, false, '[]');
    RAISE EXCEPTION 'FAIL catalog_rows accepted a non-object source';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, filters) VALUES ('m38-x', 'movie', 'popular', 'X', 99, false, '[]');
    RAISE EXCEPTION 'FAIL catalog_rows accepted non-object filters';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  INSERT INTO tivio.central_collections (title) VALUES ('M38') RETURNING id INTO v_id;
  INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule) VALUES (v_id, 'Gemischt', 'mixed', '{}');
  BEGIN
    INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule) VALUES (v_id, 'X', 'episode', '{}');
    RAISE EXCEPTION 'FAIL folders accepted an unknown kind';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule, source) VALUES (v_id, 'X', 'movie', '{}', '{"type": "addon"}');
    RAISE EXCEPTION 'FAIL folders accepted an unknown source type';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule, filters) VALUES (v_id, 'X', 'movie', '{}', '"x"');
    RAISE EXCEPTION 'FAIL folders accepted non-object filters';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  -- (Since migration 39 a rating is a certification of a country.)
  INSERT INTO tivio.title_ratings (kind, stremio_id, certification, set_by) VALUES ('movie', 'tt0111161', '12', 'root'), ('series', 'tmdb:1399', '16', 'root');
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, certification, set_by) VALUES ('movie', 'tt0068646', '7', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted FSK 7';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, certification, set_by) VALUES ('movie', 'imdb:x', '12', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted a malformed id';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, certification, set_by) VALUES ('movie', 'tt0111161', '16', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted a second rating of one title';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
  INSERT INTO tivio.title_facts (kind, tmdb, facts) VALUES ('movie', 278, '{"rating": 8.7}');
  BEGIN
    INSERT INTO tivio.title_facts (kind, tmdb, facts) VALUES ('movie', 0, '{}');
    RAISE EXCEPTION 'FAIL title_facts accepted tmdb 0';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_facts (kind, tmdb, facts) VALUES ('mixed', 278, '{}');
    RAISE EXCEPTION 'FAIL title_facts accepted the kind mixed';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;

-- Rows and a folder as an older service writes them (no source), one
-- builtin row's source taken away.
INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin)
VALUES ('m38-old', 'movie', 'year', '{"year_from": 1990, "year_to": 1999}', 'Die 90er', 98, false);
UPDATE tivio.catalog_rows SET source = NULL WHERE id = 'movie-popular';
INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule)
SELECT id, 'Alt', 'movie', '{"keywords": [207317], "sort": "popularity.desc"}'
  FROM tivio.central_collections WHERE title = 'M38';
SQL
migration_38_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT source FROM tivio.catalog_rows WHERE id = 'm38-old')
     IS DISTINCT FROM '{"type": "tmdb", "template": "year", "params": {"year_from": 1990, "year_to": 1999}}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 38 derived the row source %',
      (SELECT source FROM tivio.catalog_rows WHERE id = 'm38-old');
  END IF;
  IF (SELECT source FROM tivio.catalog_rows WHERE id = 'movie-popular')
     IS DISTINCT FROM '{"type": "tmdb", "template": "popular", "params": {}}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 38 derived the builtin source %',
      (SELECT source FROM tivio.catalog_rows WHERE id = 'movie-popular');
  END IF;
  IF (SELECT source->>'type' || '/' || template FROM tivio.catalog_rows WHERE id = 'm38-mixed') IS DISTINCT FROM 'list/list' THEN
    RAISE EXCEPTION 'FAIL migration 38 replaced a stored list source';
  END IF;
  IF (SELECT f.source FROM tivio.central_collection_folders AS f WHERE f.title = 'Alt')
     IS DISTINCT FROM '{"type": "tmdb", "template": "discover", "params": {"keywords": [207317], "sort": "popularity.desc"}}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 38 derived the folder source %',
      (SELECT f.source FROM tivio.central_collection_folders AS f WHERE f.title = 'Alt');
  END IF;
  IF EXISTS (SELECT 1 FROM tivio.catalog_rows WHERE source IS NULL)
     OR EXISTS (SELECT 1 FROM tivio.central_collection_folders WHERE source IS NULL)
     OR (SELECT filters FROM tivio.catalog_rows WHERE id = 'm38-old') <> '{}'::jsonb
     OR (SELECT f.filters FROM tivio.central_collection_folders AS f WHERE f.title = 'Alt') <> '{}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 38 left a source NULL or set filters';
  END IF;
  IF (SELECT count(*) FROM tivio.title_ratings WHERE stremio_id IN ('tt0111161', 'tmdb:1399')) <> 2
     OR NOT EXISTS (SELECT 1 FROM tivio.title_facts WHERE kind = 'movie' AND tmdb = 278) THEN
    RAISE EXCEPTION 'FAIL migration 38 lost stored ratings or facts';
  END IF;
END $$;
CREATE TEMP TABLE m38 (rows_state jsonb, folders_state jsonb) ON COMMIT DROP;
INSERT INTO m38 SELECT
  (SELECT jsonb_agg(jsonb_build_array(id, kind, source, filters) ORDER BY id) FROM tivio.catalog_rows),
  (SELECT jsonb_agg(jsonb_build_array(id, kind, source, filters) ORDER BY id) FROM tivio.central_collection_folders);
SQL
migration_38_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT jsonb_agg(jsonb_build_array(id, kind, source, filters) ORDER BY id) FROM tivio.catalog_rows)
       IS DISTINCT FROM (SELECT rows_state FROM m38)
     OR (SELECT jsonb_agg(jsonb_build_array(id, kind, source, filters) ORDER BY id) FROM tivio.central_collection_folders)
       IS DISTINCT FROM (SELECT folders_state FROM m38) THEN
    RAISE EXCEPTION 'FAIL migration 38 changed something on a further run';
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Startseite (migration 38)"
ok "Startseite (migration 38)"

# 26. Land und Sprache (migration 39): Root's ratings carry a country and a
#     certification of its system (a German one is an FSK value), the column
#     fsk is gone. Then, inside a rolled-back transaction, the tables are put
#     back as before migration 39 (fsk, filters with max_fsk) and migration
#     39 runs: the ratings become German certifications, "max_fsk": n
#     becomes "max_rating": {"country": "DE", "certification": "n"} in rows
#     and folders (other keys kept; filters that already carry max_rating,
#     or both, stay as they are), and a further run changes nothing.
MIGRATION_39="$ROOT/database/migrations/00000000000039_land_sprache.sql"
migration_39_body() { sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_39"; }
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
SQL
echo "$FOLDERS_BEFORE_40"
cat <<'SQL'
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000039') THEN
    RAISE EXCEPTION 'FAIL migration 39 not recorded';
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema = 'tivio' AND table_name = 'title_ratings' AND column_name = 'fsk') THEN
    RAISE EXCEPTION 'FAIL tivio.title_ratings.fsk still exists';
  END IF;
  DELETE FROM tivio.title_ratings;
  INSERT INTO tivio.title_ratings (kind, stremio_id, certification, set_by) VALUES ('movie', 'tt0111161', '12', 'root');
  IF (SELECT country FROM tivio.title_ratings WHERE stremio_id = 'tt0111161') <> 'DE' THEN
    RAISE EXCEPTION 'FAIL title_ratings.country is not DE by default';
  END IF;
  INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by) VALUES ('movie', 'tt0068646', 'US', 'PG-13', 'root');
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by) VALUES ('movie', 'tt0000001', 'DE', 'PG-13', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted a German PG-13';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by) VALUES ('movie', 'tt0000001', 'us', 'R', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted the country us';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by) VALUES ('movie', 'tt0000001', 'US', ' R', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted a certification with a blank';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by) VALUES ('movie', 'tt0000001', 'US', '', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted an empty certification';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.title_ratings (kind, stremio_id, country, set_by) VALUES ('movie', 'tt0000001', 'US', 'root');
    RAISE EXCEPTION 'FAIL title_ratings accepted no certification';
  EXCEPTION WHEN not_null_violation THEN NULL;
  END;
END $$;

-- The tables as before migration 39.
DELETE FROM tivio.title_ratings;
ALTER TABLE tivio.title_ratings DROP COLUMN country, DROP COLUMN certification;
ALTER TABLE tivio.title_ratings ADD COLUMN fsk smallint NOT NULL CHECK (fsk IN (0, 6, 12, 16, 18));
INSERT INTO tivio.title_ratings (kind, stremio_id, fsk, set_by)
VALUES ('movie', 'tt0111161', 12, 'root'), ('series', 'tmdb:1399', 0, 'root');
INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin, filters) VALUES
  ('m39-fsk', 'movie', 'popular', 'A', 97, false, '{"max_fsk": 16, "min_rating": 7.5}'),
  ('m39-new', 'movie', 'popular', 'B', 96, false, '{"max_rating": {"country": "US", "certification": "PG-13"}}'),
  ('m39-both', 'movie', 'popular', 'C', 95, false, '{"max_fsk": 12, "max_rating": {"country": "DE", "certification": "6"}}'),
  ('m39-none', 'movie', 'popular', 'D', 94, false, '{"min_votes": 10}');
INSERT INTO tivio.central_collections (title) VALUES ('M39');
INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule, filters)
SELECT id, 'M39-Ordner', 'movie', '{}', '{"max_fsk": 0, "release": "released"}'
  FROM tivio.central_collections WHERE title = 'M39';
SQL
migration_39_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT string_agg(kind || '/' || stremio_id || '=' || country || ':' || certification, ', ' ORDER BY stremio_id)
        FROM tivio.title_ratings)
     IS DISTINCT FROM 'series/tmdb:1399=DE:0, movie/tt0111161=DE:12' THEN
    RAISE EXCEPTION 'FAIL migration 39 converted the ratings to %',
      (SELECT string_agg(stremio_id || '=' || country || ':' || certification, ', ') FROM tivio.title_ratings);
  END IF;
  IF (SELECT filters FROM tivio.catalog_rows WHERE id = 'm39-fsk')
     IS DISTINCT FROM '{"max_rating": {"country": "DE", "certification": "16"}, "min_rating": 7.5}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 39 converted the row filters to %',
      (SELECT filters FROM tivio.catalog_rows WHERE id = 'm39-fsk');
  END IF;
  IF (SELECT filters FROM tivio.catalog_rows WHERE id = 'm39-new')
       IS DISTINCT FROM '{"max_rating": {"country": "US", "certification": "PG-13"}}'::jsonb
     OR (SELECT filters FROM tivio.catalog_rows WHERE id = 'm39-both')
       IS DISTINCT FROM '{"max_fsk": 12, "max_rating": {"country": "DE", "certification": "6"}}'::jsonb
     OR (SELECT filters FROM tivio.catalog_rows WHERE id = 'm39-none')
       IS DISTINCT FROM '{"min_votes": 10}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 39 changed filters without (only) max_fsk';
  END IF;
  IF (SELECT f.filters FROM tivio.central_collection_folders AS f WHERE f.title = 'M39-Ordner')
     IS DISTINCT FROM '{"max_rating": {"country": "DE", "certification": "0"}, "release": "released"}'::jsonb THEN
    RAISE EXCEPTION 'FAIL migration 39 converted the folder filters to %',
      (SELECT f.filters FROM tivio.central_collection_folders AS f WHERE f.title = 'M39-Ordner');
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema = 'tivio' AND table_name = 'title_ratings' AND column_name = 'fsk') THEN
    RAISE EXCEPTION 'FAIL migration 39 kept the column fsk';
  END IF;
END $$;
CREATE TEMP TABLE m39 (state jsonb) ON COMMIT DROP;
INSERT INTO m39 SELECT jsonb_build_array(
  (SELECT jsonb_agg(jsonb_build_array(id, filters) ORDER BY id) FROM tivio.catalog_rows),
  (SELECT jsonb_agg(jsonb_build_array(id, filters) ORDER BY id) FROM tivio.central_collection_folders),
  (SELECT jsonb_agg(jsonb_build_array(kind, stremio_id, country, certification) ORDER BY kind, stremio_id) FROM tivio.title_ratings));
SQL
migration_39_body
cat <<'SQL'
DO $$
BEGIN
  IF jsonb_build_array(
       (SELECT jsonb_agg(jsonb_build_array(id, filters) ORDER BY id) FROM tivio.catalog_rows),
       (SELECT jsonb_agg(jsonb_build_array(id, filters) ORDER BY id) FROM tivio.central_collection_folders),
       (SELECT jsonb_agg(jsonb_build_array(kind, stremio_id, country, certification) ORDER BY kind, stremio_id) FROM tivio.title_ratings))
     IS DISTINCT FROM (SELECT state FROM m39) THEN
    RAISE EXCEPTION 'FAIL migration 39 changed something on a further run';
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Land und Sprache (migration 39)"
ok "Land und Sprache (migration 39)"

# 27. Sammlungen als eigene Startseiten (migration 40): collections have a
#     view mode (TABBED_GRID or HOME), folders a tile (https picture up to
#     2000 characters, POSTER or LANDSCAPE, #RRGGBB color) and no longer
#     kind, rule, source, filters, include, exclude: those are the rows'
#     (tivio.central_collection_rows, only tivio_app reaches it, the checks
#     hold, rows go with their folder, a folder may have none). Then,
#     inside a rolled-back transaction, the tables are put back as before
#     migration 40 and it runs: every folder becomes exactly one row with
#     its title and values, the new columns get their defaults; a further
#     run changes nothing, and neither does one with the old columns back
#     (a folder that has a row gets no further one).
MIGRATION_40="$ROOT/database/migrations/00000000000040_sammlungen_startseiten.sql"
migration_40_body() { sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_40"; }
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
DO $$
DECLARE
  v_priv text;
  v_id uuid;
  v_folder uuid;
  v_bad text;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000040') THEN
    RAISE EXCEPTION 'FAIL migration 40 not recorded';
  END IF;
  FOREACH v_priv IN ARRAY ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE'] LOOP
    IF NOT has_table_privilege('tivio_app', 'tivio.central_collection_rows', v_priv) THEN
      RAISE EXCEPTION 'FAIL tivio_app lacks % on tivio.central_collection_rows', v_priv;
    END IF;
  END LOOP;
  IF has_table_privilege('anon', 'tivio.central_collection_rows', 'SELECT')
     OR has_table_privilege('authenticated', 'tivio.central_collection_rows', 'SELECT') THEN
    RAISE EXCEPTION 'FAIL anon or authenticated may read tivio.central_collection_rows';
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema = 'tivio' AND table_name = 'central_collection_folders'
                AND column_name IN ('kind', 'rule', 'source', 'filters', 'include', 'exclude')) THEN
    RAISE EXCEPTION 'FAIL central_collection_folders still has row columns';
  END IF;
  INSERT INTO tivio.central_collections (title) VALUES ('M40') RETURNING id INTO v_id;
  IF (SELECT view_mode FROM tivio.central_collections WHERE id = v_id) <> 'TABBED_GRID' THEN
    RAISE EXCEPTION 'FAIL view_mode is not TABBED_GRID by default';
  END IF;
  UPDATE tivio.central_collections SET view_mode = 'HOME' WHERE id = v_id;
  BEGIN
    UPDATE tivio.central_collections SET view_mode = 'GRID' WHERE id = v_id;
    RAISE EXCEPTION 'FAIL central_collections accepted the view mode GRID';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  INSERT INTO tivio.central_collection_folders (collection_id, title) VALUES (v_id, 'Netflix')
    RETURNING id INTO v_folder;
  IF (SELECT tile_shape || coalesce(cover_url, '-') || coalesce(tile_color, '-')
        FROM tivio.central_collection_folders WHERE id = v_folder) <> 'POSTER--' THEN
    RAISE EXCEPTION 'FAIL folder tile defaults are not POSTER without picture and color';
  END IF;
  UPDATE tivio.central_collection_folders
     SET cover_url = 'https://image.tmdb.org/t/p/original/x.png', tile_color = '#e50914', tile_shape = 'LANDSCAPE'
   WHERE id = v_folder;
  FOREACH v_bad IN ARRAY ARRAY['http://img.example/x.png', '/x.png', 'https://', 'https://a b',
                               'https://img.example/' || repeat('x', 2000)] LOOP
    BEGIN
      UPDATE tivio.central_collection_folders SET cover_url = v_bad WHERE id = v_folder;
      RAISE EXCEPTION 'FAIL folders accepted the picture %', left(v_bad, 40);
    EXCEPTION WHEN check_violation THEN NULL;
    END;
  END LOOP;
  FOREACH v_bad IN ARRAY ARRAY['E50914', '#E5091', '#E50914FF', '#G50914', 'red'] LOOP
    BEGIN
      UPDATE tivio.central_collection_folders SET tile_color = v_bad WHERE id = v_folder;
      RAISE EXCEPTION 'FAIL folders accepted the color %', v_bad;
    EXCEPTION WHEN check_violation THEN NULL;
    END;
  END LOOP;
  BEGIN
    UPDATE tivio.central_collection_folders SET tile_shape = 'SQUARE' WHERE id = v_folder;
    RAISE EXCEPTION 'FAIL folders accepted the shape SQUARE';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  INSERT INTO tivio.central_collection_rows (folder_id, title, kind) VALUES (v_folder, 'Filme', 'movie');
  INSERT INTO tivio.central_collection_rows (folder_id, title, kind, position, source)
  VALUES (v_folder, 'Gemischt', 'mixed', 1,
          '{"type": "list", "provider": "trakt", "id": "u/x", "url": "https://trakt.tv/users/u/lists/x", "name": "X"}');
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind) VALUES (v_folder, 'X', 'episode');
    RAISE EXCEPTION 'FAIL rows accepted an unknown kind';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind) VALUES (v_folder, ' ', 'movie');
    RAISE EXCEPTION 'FAIL rows accepted a blank title';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind) VALUES (v_folder, repeat('x', 101), 'movie');
    RAISE EXCEPTION 'FAIL rows accepted a title of 101 characters';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind, source) VALUES (v_folder, 'X', 'movie', '{"type": "addon"}');
    RAISE EXCEPTION 'FAIL rows accepted an unknown source type';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind, filters) VALUES (v_folder, 'X', 'movie', '"x"');
    RAISE EXCEPTION 'FAIL rows accepted non-object filters';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind, rule) VALUES (v_folder, 'X', 'movie', '[]');
    RAISE EXCEPTION 'FAIL rows accepted a non-object rule';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO tivio.central_collection_rows (folder_id, title, kind) VALUES (gen_random_uuid(), 'X', 'movie');
    RAISE EXCEPTION 'FAIL rows accepted an unknown folder';
  EXCEPTION WHEN foreign_key_violation THEN NULL;
  END;
  -- A folder without rows is fine.
  INSERT INTO tivio.central_collection_folders (collection_id, title) VALUES (v_id, 'Leer');
  DELETE FROM tivio.central_collection_folders WHERE id = v_folder;
  IF EXISTS (SELECT 1 FROM tivio.central_collection_rows WHERE folder_id = v_folder) THEN
    RAISE EXCEPTION 'FAIL rows survived their folder';
  END IF;
END $$;

-- The tables as before migration 40, with two folders.
DELETE FROM tivio.central_collections;
DROP TABLE tivio.central_collection_rows;
ALTER TABLE tivio.central_collections DROP COLUMN view_mode;
ALTER TABLE tivio.central_collection_folders
    DROP COLUMN cover_url, DROP COLUMN tile_shape, DROP COLUMN tile_color;
SQL
echo "$FOLDERS_BEFORE_40"
cat <<'SQL'
INSERT INTO tivio.central_collections (title) VALUES ('M40');
INSERT INTO tivio.central_collection_folders
       (collection_id, title, kind, rule, include, exclude, position, source, filters)
SELECT id, 'Weihnachtsfilme', 'movie', '{"keywords": [207317], "sort": "popularity.desc"}',
       '{tt0099785,tmdb:771}', '{tt0104431}', 3,
       '{"type": "tmdb", "template": "discover", "params": {"keywords": [207317], "sort": "popularity.desc"}}',
       '{"min_rating": 6.5}'
  FROM tivio.central_collections WHERE title = 'M40';
INSERT INTO tivio.central_collection_folders (collection_id, title, kind, rule, position, source)
SELECT id, 'Liste', 'mixed', '{}', 4,
       '{"type": "list", "provider": "trakt", "id": "u/x", "url": "https://trakt.tv/users/u/lists/x", "name": "X"}'
  FROM tivio.central_collections WHERE title = 'M40';
SQL
migration_40_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio.central_collection_rows) <> 2
     OR EXISTS (SELECT 1 FROM tivio.central_collection_folders AS f
                 WHERE (SELECT count(*) FROM tivio.central_collection_rows AS r WHERE r.folder_id = f.id) <> 1) THEN
    RAISE EXCEPTION 'FAIL migration 40 did not make exactly one row per folder';
  END IF;
  IF (SELECT jsonb_agg(jsonb_build_array(f.title, r.title, r.kind, r.rule, r.include, r.exclude, r.position, r.source, r.filters)
                       ORDER BY f.position)
        FROM tivio.central_collection_folders AS f
        JOIN tivio.central_collection_rows AS r ON r.folder_id = f.id)
     IS DISTINCT FROM jsonb_build_array(
       jsonb_build_array('Weihnachtsfilme', 'Weihnachtsfilme', 'movie',
         '{"keywords": [207317], "sort": "popularity.desc"}'::jsonb,
         '["tt0099785", "tmdb:771"]'::jsonb, '["tt0104431"]'::jsonb, 0,
         '{"type": "tmdb", "template": "discover", "params": {"keywords": [207317], "sort": "popularity.desc"}}'::jsonb,
         '{"min_rating": 6.5}'::jsonb),
       jsonb_build_array('Liste', 'Liste', 'mixed', '{}'::jsonb, '[]'::jsonb, '[]'::jsonb, 0,
         '{"type": "list", "provider": "trakt", "id": "u/x", "url": "https://trakt.tv/users/u/lists/x", "name": "X"}'::jsonb,
         '{}'::jsonb)) THEN
    RAISE EXCEPTION 'FAIL migration 40 made the rows %',
      (SELECT jsonb_agg(to_jsonb(r)) FROM tivio.central_collection_rows AS r);
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema = 'tivio' AND table_name = 'central_collection_folders'
                AND column_name IN ('kind', 'rule', 'source', 'filters', 'include', 'exclude')) THEN
    RAISE EXCEPTION 'FAIL migration 40 kept row columns on the folders';
  END IF;
  IF EXISTS (SELECT 1 FROM tivio.central_collections WHERE view_mode <> 'TABBED_GRID')
     OR EXISTS (SELECT 1 FROM tivio.central_collection_folders
                 WHERE tile_shape <> 'POSTER' OR cover_url IS NOT NULL OR tile_color IS NOT NULL) THEN
    RAISE EXCEPTION 'FAIL migration 40 set other defaults';
  END IF;
END $$;
CREATE TEMP TABLE m40 (state jsonb) ON COMMIT DROP;
INSERT INTO m40 SELECT jsonb_build_array(
  (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM tivio.central_collection_rows AS r),
  (SELECT jsonb_agg(to_jsonb(f) ORDER BY f.id) FROM tivio.central_collection_folders AS f),
  (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM tivio.central_collections AS c));
SQL
migration_40_body
cat <<'SQL'
DO $$
BEGIN
  IF jsonb_build_array(
       (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM tivio.central_collection_rows AS r),
       (SELECT jsonb_agg(to_jsonb(f) ORDER BY f.id) FROM tivio.central_collection_folders AS f),
       (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM tivio.central_collections AS c))
     IS DISTINCT FROM (SELECT state FROM m40) THEN
    RAISE EXCEPTION 'FAIL migration 40 changed something on a further run';
  END IF;
END $$;
SQL
echo "$FOLDERS_BEFORE_40"
migration_40_body
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM tivio.central_collection_rows AS r)
     IS DISTINCT FROM (SELECT state->0 FROM m40) THEN
    RAISE EXCEPTION 'FAIL migration 40 gave a folder with a row a further one';
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Sammlungen als eigene Startseiten (migration 40)"
ok "Sammlungen als eigene Startseiten (migration 40)"

# 28. Kachelbilder (migration 41): folders have a logo (tile_logo, an https
#     address on image.tmdb.org up to 2000 characters, NULL by default);
#     a further run of the migration changes nothing.
MIGRATION_41="$ROOT/database/migrations/00000000000041_kachelbilder.sql"
{
cat <<'SQL'
BEGIN;
SET LOCAL client_min_messages = warning;
DO $$
DECLARE
  v_id uuid;
  v_folder uuid;
  v_bad text;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations WHERE version = '00000000000041') THEN
    RAISE EXCEPTION 'FAIL migration 41 not recorded';
  END IF;
  INSERT INTO tivio.central_collections (title) VALUES ('M41') RETURNING id INTO v_id;
  INSERT INTO tivio.central_collection_folders (collection_id, title) VALUES (v_id, 'Netflix')
    RETURNING id INTO v_folder;
  IF (SELECT tile_logo FROM tivio.central_collection_folders WHERE id = v_folder) IS NOT NULL THEN
    RAISE EXCEPTION 'FAIL folders have a logo by default';
  END IF;
  UPDATE tivio.central_collection_folders
     SET tile_logo = 'https://image.tmdb.org/t/p/original/wwemzKWzjKYJFfCeiB57q3r4Bcm.svg'
   WHERE id = v_folder;
  FOREACH v_bad IN ARRAY ARRAY['http://image.tmdb.org/t/p/original/x.png', 'https://img.example/x.png',
                               'https://image.tmdb.org.evil/x.png', 'https://image.tmdb.org/a b.png',
                               'https://image.tmdb.org/' || repeat('x', 2000)] LOOP
    BEGIN
      UPDATE tivio.central_collection_folders SET tile_logo = v_bad WHERE id = v_folder;
      RAISE EXCEPTION 'FAIL folders accepted the logo %', left(v_bad, 40);
    EXCEPTION WHEN check_violation THEN NULL;
    END;
  END LOOP;
END $$;
CREATE TEMP TABLE m41 (state jsonb) ON COMMIT DROP;
INSERT INTO m41 SELECT (SELECT jsonb_agg(to_jsonb(f) ORDER BY f.id) FROM tivio.central_collection_folders AS f);
SQL
sed -e '/^BEGIN;$/d' -e '/^COMMIT;$/d' "$MIGRATION_41"
cat <<'SQL'
DO $$
BEGIN
  IF (SELECT jsonb_agg(to_jsonb(f) ORDER BY f.id) FROM tivio.central_collection_folders AS f)
     IS DISTINCT FROM (SELECT state FROM m41) THEN
    RAISE EXCEPTION 'FAIL migration 41 changed something on a further run';
  END IF;
END $$;
ROLLBACK;
SQL
} | psql_admin -q >/dev/null || fail "Kachelbilder (migration 41)"
ok "Kachelbilder (migration 41)"

echo "tivio schema checks passed"
