BEGIN;

-- Tivio: requests of missing titles to Radarr and Sonarr (spec "Anfragen an
-- Radarr und Sonarr", 2026-12-03). One connection per service, its API key
-- sealed by the service (AAD `request_service:{kind}`), and the right to
-- request per profile. Grants come from the default privileges of the schema
-- tivio (migration 12).

CREATE TABLE IF NOT EXISTS tivio.request_services (
    kind text PRIMARY KEY CHECK (kind IN ('radarr', 'sonarr')),
    url text NOT NULL,
    api_key_enc bytea NOT NULL,
    quality_profile_id integer CHECK (quality_profile_id > 0),
    -- The profile's name as the service listed it when Root chose it (display only).
    quality_profile_name text,
    root_folder_path text,
    minimum_availability text CHECK (minimum_availability IN ('announced', 'inCinemas', 'released')),
    -- Set when the key no longer opens with the service's secret key (e.g.
    -- after TIVIO_SECRET_KEY changed): the service then counts as incomplete
    -- until Root enters the key again.
    key_unreadable boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS tivio.profile_request_rights (
    user_id uuid NOT NULL REFERENCES auth.users(id) ON DELETE CASCADE,
    profile_index smallint NOT NULL CHECK (profile_index BETWEEN 1 AND 6),
    granted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, profile_index)
);

-------------------------------------------------------------------------------
-- Profile deletion also removes the profile's request right.
-- Body copied from migration 12; only the last DELETE is new.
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

    delete from public.plugins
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
end;
$function$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000024')
ON CONFLICT (version) DO NOTHING;

COMMIT;
