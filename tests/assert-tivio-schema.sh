#!/usr/bin/env bash
# Checks the tivio schema (migrations 12-26) against one database:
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
if grep -E '^PGRST_DB_SCHEMAS=' "$ROOT/aio/defaults.env" | grep -qw tivio; then
    fail "tivio is listed in PGRST_DB_SCHEMAS"
fi
ok "tivio not in PGRST_DB_SCHEMAS"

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

# 9. TMDB-Schlüssel des Profils (migration 22): the profile's own key, else
#    the one of profile 1, else NULL; a blank key (spaces, tabs, line
#    breaks) counts as none. Only tivio_app may call the function.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 'tivio-d2@example.test');
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 1, 'tmdb', '{"api_key":"k1"}');
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS DISTINCT FROM 'k1' THEN
    RAISE EXCEPTION 'FAIL profile 3 without a key does not get the key of profile 1';
  END IF;
END $$;
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000d2', 3, 'tmdb', '{"api_key":"k3"}');
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS DISTINCT FROM 'k3' THEN
    RAISE EXCEPTION 'FAIL profile 3 does not get its own key';
  END IF;
END $$;
UPDATE public.provider_credentials SET credential_json = '{"api_key":"  "}'
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS DISTINCT FROM 'k1' THEN
    RAISE EXCEPTION 'FAIL a blank key in profile 3 does not fall back to profile 1';
  END IF;
END $$;
UPDATE public.provider_credentials
   SET credential_json = jsonb_build_object('api_key', E'\t\n \r')
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS DISTINCT FROM 'k1' THEN
    RAISE EXCEPTION 'FAIL a key of tabs and line breaks in profile 3 does not fall back to profile 1';
  END IF;
END $$;
UPDATE public.provider_credentials
   SET credential_json = jsonb_build_object('api_key', E'\tk3\n')
 WHERE user_id = '00000000-0000-0000-0000-0000000000d2' AND profile_id = 3;
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS DISTINCT FROM 'k3' THEN
    RAISE EXCEPTION 'FAIL a key between a tab and a line break is not trimmed';
  END IF;
END $$;
DELETE FROM public.provider_credentials WHERE user_id = '00000000-0000-0000-0000-0000000000d2';
DO $$
BEGIN
  IF tivio.profile_tmdb_key('00000000-0000-0000-0000-0000000000d2', 3) IS NOT NULL THEN
    RAISE EXCEPTION 'FAIL an account without TMDB rows gets a key';
  END IF;
  IF has_function_privilege('authenticated', 'tivio.profile_tmdb_key(uuid,integer)', 'EXECUTE')
     OR has_function_privilege('anon', 'tivio.profile_tmdb_key(uuid,integer)', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL authenticated or anon may call tivio.profile_tmdb_key';
  END IF;
  IF NOT has_function_privilege('tivio_app', 'tivio.profile_tmdb_key(uuid,integer)', 'EXECUTE') THEN
    RAISE EXCEPTION 'FAIL tivio_app may not call tivio.profile_tmdb_key';
  END IF;
END $$;
ROLLBACK;
SQL
ok "TMDB-Schlüssel des Profils"

# 10. Tivio-Clients auf der Geräteseite (migration 23): register_current_session
#     (through register_current_device) accepts 'Tivio Web' and 'Tivio TV',
#     still refuses other names, and list_my_sessions lists the Tivio rows.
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
                               'tivio.skip_profile_defaults=on']) THEN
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
  IF v_flags IS DISTINCT FROM '1:false:false 2:true:false' THEN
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

echo "tivio schema checks passed"
