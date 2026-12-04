BEGIN;

-- Tivio: central integrations (spec "Zentrale Integrationen", 2026-12-04,
-- task 1). Root sets standards for the integrations (TMDB, MDBList, Anime
-- Skip, IntroDB); Tivio distributes them to every profile of every account
-- unless the profile has changed the value itself. This migration holds the
-- data and the functions Tivio uses for that:
--
--  - integration_standards: Root's standard value per setting (no row =
--    "not set, the app decides");
--  - integration_standard_keys: Root's standard key per provider, sealed by
--    Tivio (never in plain text here) and the sha256 hex of the key;
--  - integration_ledger: every value (hash) Tivio has ever distributed to a
--    profile, per device state ('tv', 'mobile') or for its keys ('keys'),
--    with when it was first recorded (created_at) and last distributed
--    (last_at): the last value distributed keeps following, empty values,
--    app defaults and earlier values only for a short grace period;
--  - integration_seen: device states Tivio has looked at. A device state
--    without a row is new (gets every standard); introduced = true marks the
--    states that existed before this migration (first introduction rules).
--
-- tivio_app reads and writes the four tables (default privileges of the
-- schema tivio, migration 12) and gets no grant on profile_settings_blobs or
-- provider_credentials, only the functions below (SECURITY DEFINER, only
-- tivio_app may call them). No function returns a key of a profile: only
-- its sha256 hex.
--
-- Also: tivio.profile_tmdb_key (migration 22) is replaced by
-- tivio.profile_tmdb_keys, which returns the profile's own key and the one
-- of profile 1 separately (Tivio puts Root's standard key between them).
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

-------------------------------------------------------------------------------
-- 1. Tables.
-------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS tivio.integration_standards (
    setting_id text PRIMARY KEY CHECK (btrim(setting_id) <> ''),
    value jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tivio.integration_standard_keys (
    provider text PRIMARY KEY CHECK (btrim(provider) <> ''),
    sealed bytea NOT NULL,
    key_hash text NOT NULL CHECK (key_hash ~ '^[0-9a-f]{64}$'),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tivio.integration_ledger (
    user_id uuid NOT NULL REFERENCES auth.users(id) ON DELETE CASCADE,
    profile_id integer NOT NULL CHECK (profile_id BETWEEN 1 AND 6),
    platform text NOT NULL CHECK (platform IN ('tv', 'mobile', 'keys')),
    setting_id text NOT NULL,
    value_hash text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, profile_id, platform, setting_id, value_hash)
);

CREATE TABLE IF NOT EXISTS tivio.integration_seen (
    user_id uuid NOT NULL REFERENCES auth.users(id) ON DELETE CASCADE,
    profile_id integer NOT NULL CHECK (profile_id BETWEEN 1 AND 6),
    platform text NOT NULL CHECK (platform IN ('tv', 'mobile')),
    introduced boolean NOT NULL,
    PRIMARY KEY (user_id, profile_id, platform)
);

-- The device states that exist at the introduction. Only on the first run:
-- a state that appears afterwards is new, also when this migration runs
-- again.
INSERT INTO tivio.integration_seen (user_id, profile_id, platform, introduced)
SELECT b.user_id, b.profile_id, b.platform, true
  FROM public.profile_settings_blobs AS b
 WHERE b.platform IN ('tv', 'mobile')
   AND NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations
                    WHERE version = '00000000000027')
ON CONFLICT DO NOTHING;

-------------------------------------------------------------------------------
-- 2. Device states.
-------------------------------------------------------------------------------

-- Every device state ('tv', 'mobile') of every account; seen = Tivio has
-- looked at it before (integration_mark_seen or the introduction).
CREATE OR REPLACE FUNCTION tivio.integration_blobs()
RETURNS TABLE(user_id uuid, profile_id integer, platform text, settings_json jsonb,
              updated_at timestamptz, seen boolean)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select b.user_id, b.profile_id, b.platform, b.settings_json, b.updated_at,
           exists (select 1 from tivio.integration_seen as s
                    where s.user_id = b.user_id
                      and s.profile_id = b.profile_id
                      and s.platform = b.platform) as seen
      from public.profile_settings_blobs as b
     where b.platform in ('tv', 'mobile')
     order by b.user_id, b.profile_id, b.platform;
$$;

-- Like public.sync_push_profile_settings_blob_guarded, for a named account:
-- writes the device state only when it still has the version Tivio read
-- (p_expected = its updated_at; NULL = there was none), else SQLSTATE 40001.
-- Returns the updated_at of the state; an unchanged state is not written.
-- The write is audited like an app push (sync_push_audit_logs), marked as
-- Tivio's.
CREATE OR REPLACE FUNCTION tivio.integration_write_blob(
    p_user uuid,
    p_profile integer,
    p_platform text,
    p_settings jsonb,
    p_expected timestamptz
)
RETURNS timestamptz
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
DECLARE
    v_new jsonb := coalesce(p_settings, '{}'::jsonb);
    v_old jsonb;
    v_current timestamptz;
    v_saved timestamptz;
BEGIN
    IF p_user IS NULL OR p_profile IS NULL OR p_profile < 1 OR p_profile > 6 THEN
        RAISE EXCEPTION 'Invalid profile id' USING ERRCODE = '22023';
    END IF;
    IF p_platform IS NULL OR p_platform NOT IN ('tv', 'mobile') THEN
        RAISE EXCEPTION 'Invalid platform' USING ERRCODE = '22023';
    END IF;
    IF jsonb_typeof(v_new) <> 'object' THEN
        RAISE EXCEPTION 'Settings must be an object' USING ERRCODE = '22023';
    END IF;

    SELECT b.updated_at, b.settings_json
      INTO v_current, v_old
      FROM public.profile_settings_blobs AS b
     WHERE b.user_id = p_user
       AND b.profile_id = p_profile
       AND b.platform = p_platform
       FOR UPDATE;

    IF FOUND THEN
        IF p_expected IS NULL OR v_current IS DISTINCT FROM p_expected THEN
            RAISE EXCEPTION 'Settings changed on another device.' USING ERRCODE = '40001';
        END IF;
        IF v_old IS NOT DISTINCT FROM v_new THEN
            RETURN v_current;
        END IF;
    ELSIF p_expected IS NOT NULL THEN
        RAISE EXCEPTION 'Settings changed on another device.' USING ERRCODE = '40001';
    END IF;

    INSERT INTO public.sync_push_audit_logs (
        surface, user_id, auth_uid, profile_id, platform,
        old_row_count, incoming_row_count, deleted_row_count,
        old_payload_hash, incoming_payload_hash, metadata
    ) VALUES (
        'profile_settings', p_user, NULL, p_profile, p_platform,
        CASE WHEN v_old IS NULL THEN 0 ELSE 1 END, 1, NULL,
        encode(extensions.digest(coalesce(v_old::text, ''), 'sha256'), 'hex'),
        encode(extensions.digest(v_new::text, 'sha256'), 'hex'),
        jsonb_build_object(
            'writer', 'tivio_integrations',
            'old_size_bytes', length(coalesce(v_old::text, '')),
            'incoming_size_bytes', length(v_new::text),
            'settings_changed', true
        )
    );

    INSERT INTO public.profile_settings_blobs AS b (user_id, profile_id, platform, settings_json, updated_at)
    VALUES (p_user, p_profile, p_platform, v_new, now())
    ON CONFLICT (user_id, profile_id, platform)
    DO UPDATE SET settings_json = excluded.settings_json, updated_at = now()
    RETURNING b.updated_at INTO v_saved;

    RETURN v_saved;
END;
$$;

-- Tivio has looked at this device state (it is no longer new).
CREATE OR REPLACE FUNCTION tivio.integration_mark_seen(p_user uuid, p_profile integer, p_platform text)
RETURNS void
    LANGUAGE sql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    insert into tivio.integration_seen (user_id, profile_id, platform, introduced)
    values (p_user, p_profile, p_platform, false)
    on conflict do nothing;
$$;

-------------------------------------------------------------------------------
-- 3. Ledger: what Tivio has distributed to a profile. Recording a value
--    again marks it as the one distributed last (last_at).
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.integration_record(
    p_user uuid,
    p_profile integer,
    p_platform text,
    p_setting text,
    p_value_hash text
)
RETURNS void
    LANGUAGE sql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    insert into tivio.integration_ledger (user_id, profile_id, platform, setting_id, value_hash)
    values (p_user, p_profile, p_platform, p_setting, p_value_hash)
    on conflict (user_id, profile_id, platform, setting_id, value_hash)
    do update set last_at = now();
$$;

-- Every entry of a profile with when it was first and last recorded.
CREATE OR REPLACE FUNCTION tivio.integration_ledger_for(p_user uuid, p_profile integer)
RETURNS TABLE(platform text, setting_id text, value_hash text, created_at timestamptz,
              last_at timestamptz)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select l.platform, l.setting_id, l.value_hash, l.created_at, l.last_at
      from tivio.integration_ledger as l
     where l.user_id = p_user
       and l.profile_id = p_profile
     order by l.platform, l.setting_id, l.value_hash;
$$;

-------------------------------------------------------------------------------
-- 4. Profiles of all accounts. Root has no account (tivio_private) and so
--    no profiles. Profile 1 always, also without a public.profiles row
--    (like tivio's request rights, db/requests.rs); deleted accounts not.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.integration_profiles()
RETURNS TABLE(user_id uuid, profile_id integer, email text, profile_name text)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    with x as (
        select u.id as user_id, 1 as profile_id
          from auth.users as u
         where u.deleted_at is null
        union
        select p.user_id, p.profile_index
          from public.profiles as p
          join auth.users as u on u.id = p.user_id
         where u.deleted_at is null
           and p.profile_index between 2 and 6
    )
    select x.user_id, x.profile_id, coalesce(u.email::text, '') as email,
           coalesce(btrim(p.name), '') as profile_name
      from x
      join auth.users as u on u.id = x.user_id
      left join public.profiles as p
             on p.user_id = x.user_id and p.profile_index = x.profile_id
     order by x.user_id, x.profile_id;
$$;

-------------------------------------------------------------------------------
-- 5. Keys of a profile (public.provider_credentials, one row per provider
--    with credential_json {field: value}).
-------------------------------------------------------------------------------

-- The sha256 hex of every non-blank key field of the profile, never the key.
-- The value is trimmed of every Unicode White_Space character first (like
-- profile_tmdb_keys and str::trim in Tivio), so a key stored with
-- surrounding whitespace hashes like the trimmed key Tivio distributed.
CREATE OR REPLACE FUNCTION tivio.integration_key_hashes(p_user uuid, p_profile integer)
RETURNS TABLE(provider text, field text, value_hash text)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select pc.provider, f.key as field,
           encode(extensions.digest(t.value, 'sha256'), 'hex') as value_hash
      from public.provider_credentials as pc
     cross join lateral jsonb_each_text(
         case when jsonb_typeof(pc.credential_json) = 'object'
              then pc.credential_json else '{}'::jsonb end
     ) as f
     cross join lateral (
         select btrim(
             f.value,
             E'\t\n\u000B\f\r \u0085        '
             || E'         　'
         ) as value
     ) as t
     where pc.user_id = p_user
       and pc.profile_id = p_profile
       and jsonb_typeof(pc.credential_json -> f.key) = 'string'
       and t.value <> ''
     order by pc.provider, f.key;
$$;

-- Writes one key field like the apps' sync_push_provider_credentials: the
-- provider and field must be one the apps sync (normalisation of the
-- baseline; trimmed, at most 8192 characters), the other fields of the row
-- stay. A blank key is refused (delete it instead).
CREATE OR REPLACE FUNCTION tivio.integration_put_key(
    p_user uuid,
    p_profile integer,
    p_provider text,
    p_field text,
    p_value text
)
RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
DECLARE
    v_provider text := lower(btrim(coalesce(p_provider, '')));
    v_credential jsonb;
BEGIN
    IF p_user IS NULL OR p_profile IS NULL OR p_profile < 1 OR p_profile > 6 THEN
        RAISE EXCEPTION 'Invalid profile id' USING ERRCODE = '22023';
    END IF;
    IF p_field IS NULL OR p_value IS NULL THEN
        RAISE EXCEPTION 'Invalid credential payload for provider: %', v_provider
            USING ERRCODE = '22023';
    END IF;

    v_credential := public.sync_normalize_non_tracker_provider_credential(
        v_provider,
        jsonb_build_object(p_field, p_value)
    );
    IF v_credential ->> p_field = '' THEN
        RAISE EXCEPTION 'Blank credential for provider: %', v_provider USING ERRCODE = '22023';
    END IF;

    INSERT INTO public.provider_credentials AS pc (user_id, profile_id, provider, credential_json, updated_at)
    VALUES (p_user, p_profile, v_provider, v_credential, now())
    ON CONFLICT (user_id, profile_id, provider)
    DO UPDATE SET credential_json = pc.credential_json || excluded.credential_json,
                  updated_at = now()
    WHERE pc.credential_json || excluded.credential_json IS DISTINCT FROM pc.credential_json;
END;
$$;

-- Removes one key field; the row goes when no field is left (like the apps'
-- sync_delete_provider_credentials).
CREATE OR REPLACE FUNCTION tivio.integration_delete_key(
    p_user uuid,
    p_profile integer,
    p_provider text,
    p_field text
)
RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
DECLARE
    v_provider text := lower(btrim(coalesce(p_provider, '')));
BEGIN
    IF v_provider = '' OR p_field IS NULL THEN
        RETURN;
    END IF;

    UPDATE public.provider_credentials AS pc
       SET credential_json = pc.credential_json - p_field,
           updated_at = now()
     WHERE pc.user_id = p_user
       AND pc.profile_id = p_profile
       AND pc.provider = v_provider
       AND pc.credential_json ? p_field;

    IF FOUND THEN
        DELETE FROM public.provider_credentials AS pc
         WHERE pc.user_id = p_user
           AND pc.profile_id = p_profile
           AND pc.provider = v_provider
           AND pc.credential_json = '{}'::jsonb;
    END IF;
END;
$$;

-------------------------------------------------------------------------------
-- 6. Tivio's own TMDB key: the profile's own key and the one of profile 1,
--    separately (each NULL without one). Always one row. Trimmed of every
--    Unicode White_Space character like migration 22 (str::trim in Tivio).
-------------------------------------------------------------------------------
DROP FUNCTION IF EXISTS tivio.profile_tmdb_key(uuid, integer);

CREATE OR REPLACE FUNCTION tivio.profile_tmdb_keys(p_user uuid, p_profile integer)
RETURNS TABLE(own text, primary_key text)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    with k as (
        select pc.profile_id,
               nullif(btrim(
                   pc.credential_json->>'api_key',
                   E'\t\n\u000B\f\r \u0085        '
                   || E'         　'
               ), '') as api_key
          from public.provider_credentials as pc
         where pc.user_id = p_user
           and pc.provider = 'tmdb'
           and pc.profile_id in (p_profile, 1)
    )
    select (select k.api_key from k where k.profile_id = p_profile),
           (select k.api_key from k where k.profile_id = 1);
$$;

-------------------------------------------------------------------------------
-- 7. Grants: only tivio_app.
-------------------------------------------------------------------------------
REVOKE ALL ON FUNCTION tivio.integration_blobs() FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_write_blob(uuid, integer, text, jsonb, timestamptz) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_mark_seen(uuid, integer, text) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_record(uuid, integer, text, text, text) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_ledger_for(uuid, integer) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_profiles() FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_key_hashes(uuid, integer) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_put_key(uuid, integer, text, text, text) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_delete_key(uuid, integer, text, text) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.profile_tmdb_keys(uuid, integer) FROM PUBLIC, anon, authenticated;

GRANT EXECUTE ON FUNCTION tivio.integration_blobs() TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_write_blob(uuid, integer, text, jsonb, timestamptz) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_mark_seen(uuid, integer, text) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_record(uuid, integer, text, text, text) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_ledger_for(uuid, integer) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_profiles() TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_key_hashes(uuid, integer) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_put_key(uuid, integer, text, text, text) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_delete_key(uuid, integer, text, text) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.profile_tmdb_keys(uuid, integer) TO tivio_app;

-------------------------------------------------------------------------------
-- 8. Profile deletion also removes the profile's ledger and seen rows.
--    Body copied from migration 26; only the last two DELETEs are new.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.delete_profile_scoped_data(
    p_user_id uuid,
    p_profile_id integer
)
RETURNS void
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
begin
    if p_user_id is null or p_profile_id is null then
        return;
    end if;

    -- Delete source rows before their delta-event rows. Source-row triggers may
    -- emit tombstones, which are removed by the event-table deletes below.
    delete from public.addons
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.collections
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.home_catalog_settings
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.media_servers
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.profile_settings_blobs
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.profile_tracker_settings
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.provider_credentials
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.user_tracker_tokens
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watch_progress
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.library_items
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watched_items
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.library_item_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watch_progress_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watched_item_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.sync_push_audit_logs
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.user_activity_events
    where user_id = p_user_id and profile_id = p_profile_id;

    -- tivio: assignments and add-on key of the deleted profile.
    delete from tivio.profile_sources
    where user_id = p_user_id and profile_index = p_profile_id;

    -- tivio:
    delete from tivio.profile_addon_keys
    where user_id = p_user_id and profile_index = p_profile_id;

    -- tivio: the request right of the deleted profile.
    delete from tivio.profile_request_rights
    where user_id = p_user_id and profile_index = p_profile_id;

    -- tivio: what Tivio distributed to the profile and its seen device states
    -- (a new profile with this number starts over).
    delete from tivio.integration_ledger
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from tivio.integration_seen
    where user_id = p_user_id and profile_id = p_profile_id;
end;
$function$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000027')
ON CONFLICT (version) DO NOTHING;

COMMIT;
