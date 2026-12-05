BEGIN;

-- Tivio: rollout versions for the central integrations (spec "Wer zuletzt
-- ändert, gewinnt", 2026-12-05, task 1). Replaces the decision basis of
-- Weg B (migration 27: ledger of every value distributed): every change
-- Root saves to a standard value or key gets a new version, and Tivio
-- remembers which version it delivered last to each device state of a
-- profile ('tv', 'mobile') or to its keys ('keys'). A version is delivered
-- once (again after a conflict until it is); afterwards the app's changes
-- stand until Root changes that value again.
--
--  - tivio.integration_version_seq: the versions, increasing over values
--    and keys;
--  - integration_standards.version, integration_standard_keys.version: the
--    version of the current standard (a new row takes the next one, Tivio
--    sets a new one only when the value or key really changes);
--  - integration_standard_keys.removed: Root removed the key. The row stays
--    as a tombstone without the sealed key (sealed NULL) with its own
--    version and the hash of the key distributed last (key_hash), so the
--    key can be deleted from the profiles that still have exactly it;
--  - integration_delivered: the version delivered last per profile and
--    device state or keys. No row = nothing delivered yet.
--
-- integration_ledger and integration_record stay (way back), Tivio no longer
-- decides with them. Data takeover (first run only): for every ledger entry
-- the current standard counts as delivered when its value is in the ledger
-- of that profile and device, i.e. Tivio distributed it there, so nothing
-- distributed before is written again after the update (an app may have
-- changed it since). The value a device has for the current standard is
-- the one Tivio recorded last for that setting and device after the
-- standard was set (the ledger records the value as written on the
-- device; this SQL cannot translate it). A key counts as delivered when the
-- ledger or the profile's credential row has the standard key's hash.
--
-- tivio_app gets the table and the sequence explicitly and the two
-- functions below (SECURITY DEFINER, only tivio_app may call them).
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

-------------------------------------------------------------------------------
-- 1. Versions and tombstones.
-------------------------------------------------------------------------------
CREATE SEQUENCE IF NOT EXISTS tivio.integration_version_seq AS bigint;

ALTER TABLE tivio.integration_standards
    ADD COLUMN IF NOT EXISTS version bigint NOT NULL
        DEFAULT nextval('tivio.integration_version_seq');

ALTER TABLE tivio.integration_standard_keys
    ADD COLUMN IF NOT EXISTS version bigint NOT NULL
        DEFAULT nextval('tivio.integration_version_seq'),
    ADD COLUMN IF NOT EXISTS removed boolean NOT NULL DEFAULT false,
    ALTER COLUMN sealed DROP NOT NULL;

ALTER TABLE tivio.integration_standard_keys
    DROP CONSTRAINT IF EXISTS integration_standard_keys_tombstone;
ALTER TABLE tivio.integration_standard_keys
    ADD CONSTRAINT integration_standard_keys_tombstone CHECK (removed = (sealed IS NULL));

GRANT USAGE, SELECT ON SEQUENCE tivio.integration_version_seq TO tivio_app;

-------------------------------------------------------------------------------
-- 2. What Tivio delivered.
-------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS tivio.integration_delivered (
    user_id uuid NOT NULL REFERENCES auth.users(id) ON DELETE CASCADE,
    profile_id integer NOT NULL CHECK (profile_id BETWEEN 1 AND 6),
    platform text NOT NULL CHECK (platform IN ('tv', 'mobile', 'keys')),
    setting_id text NOT NULL CHECK (btrim(setting_id) <> ''),
    version bigint NOT NULL CHECK (version >= 0),
    PRIMARY KEY (user_id, profile_id, platform, setting_id)
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.integration_delivered TO tivio_app;

-- Every version delivered to a profile (setting id, or provider for 'keys').
CREATE OR REPLACE FUNCTION tivio.integration_delivered_for(p_user uuid, p_profile integer)
RETURNS TABLE(platform text, setting_id text, version bigint)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select d.platform, d.setting_id, d.version
      from tivio.integration_delivered as d
     where d.user_id = p_user
       and d.profile_id = p_profile
     order by d.platform, d.setting_id;
$$;

-- Records a delivered version; a lower one than recorded is ignored (the
-- delivered version only goes up; "Auf Standard zurücksetzen" deletes rows).
CREATE OR REPLACE FUNCTION tivio.integration_deliver(
    p_user uuid,
    p_profile integer,
    p_platform text,
    p_setting text,
    p_version bigint
)
RETURNS void
    LANGUAGE sql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    insert into tivio.integration_delivered as d (user_id, profile_id, platform, setting_id, version)
    values (p_user, p_profile, p_platform, p_setting, p_version)
    on conflict (user_id, profile_id, platform, setting_id)
    do update set version = greatest(d.version, excluded.version);
$$;

REVOKE ALL ON FUNCTION tivio.integration_delivered_for(uuid, integer) FROM PUBLIC, anon, authenticated;
REVOKE ALL ON FUNCTION tivio.integration_deliver(uuid, integer, text, text, bigint) FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.integration_delivered_for(uuid, integer) TO tivio_app;
GRANT EXECUTE ON FUNCTION tivio.integration_deliver(uuid, integer, text, text, bigint) TO tivio_app;

-------------------------------------------------------------------------------
-- 3. Data takeover from the ledger (first run only).
-------------------------------------------------------------------------------

-- Values: per device and setting the value of the current standard is the
-- one recorded last after the standard was set (anywhere); every profile
-- with that value in its ledger for this device has the current version.
WITH current_value AS (
    SELECT DISTINCT ON (l.platform, l.setting_id) l.platform, l.setting_id, l.value_hash
      FROM tivio.integration_ledger AS l
      JOIN tivio.integration_standards AS s ON s.setting_id = l.setting_id
     WHERE l.platform IN ('tv', 'mobile')
       AND l.last_at >= s.updated_at
     ORDER BY l.platform, l.setting_id, l.last_at DESC
)
INSERT INTO tivio.integration_delivered (user_id, profile_id, platform, setting_id, version)
SELECT l.user_id, l.profile_id, l.platform, l.setting_id, s.version
  FROM tivio.integration_ledger AS l
  JOIN current_value AS c
    ON c.platform = l.platform AND c.setting_id = l.setting_id AND c.value_hash = l.value_hash
  JOIN tivio.integration_standards AS s ON s.setting_id = l.setting_id
 WHERE NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations
                    WHERE version = '00000000000029')
ON CONFLICT DO NOTHING;

-- Keys: the standard key's hash in the profile's ledger or credential row.
INSERT INTO tivio.integration_delivered (user_id, profile_id, platform, setting_id, version)
SELECT x.user_id, x.profile_id, 'keys', k.provider, k.version
  FROM tivio.integration_standard_keys AS k
  JOIN (
      SELECT l.user_id, l.profile_id, l.setting_id AS provider, l.value_hash
        FROM tivio.integration_ledger AS l
       WHERE l.platform = 'keys'
      UNION
      SELECT pc.user_id, pc.profile_id, h.provider, h.value_hash
        FROM (SELECT DISTINCT user_id, profile_id FROM public.provider_credentials) AS pc
       CROSS JOIN LATERAL tivio.integration_key_hashes(pc.user_id, pc.profile_id) AS h
  ) AS x ON x.provider = k.provider AND x.value_hash = k.key_hash
 WHERE NOT k.removed
   AND NOT EXISTS (SELECT 1 FROM tivio_migrations.schema_migrations
                    WHERE version = '00000000000029')
ON CONFLICT DO NOTHING;

-------------------------------------------------------------------------------
-- 4. Profile deletion also removes the profile's delivered rows.
--    Body copied from migration 27; only the last DELETE is new.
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

    -- tivio: the versions delivered to the profile (migration 29).
    delete from tivio.integration_delivered
    where user_id = p_user_id and profile_id = p_profile_id;
end;
$function$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000029')
ON CONFLICT (version) DO NOTHING;

COMMIT;
