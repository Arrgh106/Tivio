#!/usr/bin/env bash
# Checks the tivio schema (migration 12) against the throwaway test database.
# Uses psql with $TEST_DATABASE_ADMIN_URL when both exist, else psql inside the
# tivio-testdb container (services/tivio/scripts/test-db.sh up).
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

psql_admin() {
    if [ -n "${TEST_DATABASE_ADMIN_URL:-}" ] && command -v psql >/dev/null 2>&1; then
        psql -v ON_ERROR_STOP=1 "$TEST_DATABASE_ADMIN_URL" "$@"
    else
        docker exec -i tivio-testdb psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
    fi
}

fail() { echo "FAIL $*" >&2; exit 1; }
ok() { echo "OK   $*"; }

# 1. All seven tables exist.
count=$(psql_admin -Atc "select count(*) from information_schema.tables where table_schema = 'tivio' and table_name in ('instance_admins','accounts_meta','sources','source_offers','profile_sources','profile_addon_keys','audit_log')")
[ "$count" = "7" ] || fail "expected 7 tables in schema tivio, got $count"
ok "7 tables in schema tivio"

# 2. tivio is not exposed through PostgREST.
if grep -E '^PGRST_DB_SCHEMAS=' "$ROOT/.env.example" | grep -qw tivio; then
    fail "tivio is listed in PGRST_DB_SCHEMAS"
fi
ok "tivio not in PGRST_DB_SCHEMAS"

# 3-6. Behaviour checks inside one rolled-back transaction.
psql_admin -q >/dev/null <<'SQL'
BEGIN;
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'tivio-a@example.test'),
  ('00000000-0000-0000-0000-0000000000a2', 'tivio-b@example.test');
INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url)
  VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 'jellyfin', 'S', 'https://x.test');

-- profile_index 7 must fail the CHECK.
DO $$
BEGIN
  BEGIN
    INSERT INTO tivio.profile_sources (source_id, user_id, profile_index)
      VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 7);
    RAISE EXCEPTION 'FAIL profile_index 7 was accepted';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
END $$;

-- Rows for profiles 3 and 4, an offer, and keys.
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index) VALUES
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 3),
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 4);
INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 3, 'h3'),
  ('00000000-0000-0000-0000-0000000000a1', 4, 'h4');
INSERT INTO tivio.source_offers (source_id, to_user_id, credential_enc)
  VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a2', '\x00');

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
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index)
  VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 1);
INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash)
  VALUES ('00000000-0000-0000-0000-0000000000a1', 1, 'h1');
DELETE FROM auth.users WHERE id = '00000000-0000-0000-0000-0000000000a1';
DO $$
BEGIN
  IF (SELECT count(*) FROM tivio.sources) <> 0
     OR (SELECT count(*) FROM tivio.source_offers) <> 0
     OR (SELECT count(*) FROM tivio.profile_sources) <> 0
     OR (SELECT count(*) FROM tivio.profile_addon_keys) <> 0 THEN
    RAISE EXCEPTION 'FAIL deleting auth.users did not cascade';
  END IF;
END $$;
ROLLBACK;
SQL
ok "profile_index CHECK, profile deletion, tivio_app rights, user cascade"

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

-- A push naming the managed URL changes only enabled and sort_order.
SELECT public.sync_push_addons('[{"url":"https://m/manifest.json","name":"x","enabled":false,"sort_order":9}]'::jsonb, 2);
DO $$
BEGIN
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://m/manifest.json'
        AND enabled = false AND sort_order = 9 AND name = 'Managed' AND managed_by = 'tivio') <> 1 THEN
    RAISE EXCEPTION 'FAIL managed add-on row was overwritten beyond enabled/sort_order';
  END IF;
  IF (SELECT count(*) FROM public.addons WHERE profile_id = 2 AND url = 'https://a/manifest.json') <> 0 THEN
    RAISE EXCEPTION 'FAIL unmanaged add-on not in the push survived the second push';
  END IF;
END $$;
RESET ROLE;
ROLLBACK;
SQL
ok "managed add-on rows protected from sync_push_addons"

echo "tivio schema checks passed"
