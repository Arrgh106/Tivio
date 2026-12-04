BEGIN;

-- Tivio: the Nuvio feature "Plugins" (scraper repositories that the apps
-- sync per profile) is removed (decision of 2026-12-04): the table
-- public.plugins, its sync RPC sync_push_plugins (both overloads), its
-- policy, trigger, indexes and grants, its audit entries and its parts of
-- the account overview, export, restore and profile cleanup.
--
-- Kept on purpose: the column public.profiles.uses_primary_plugins. It is
-- part of the row shape the apps read and write (sync_pull_profiles,
-- sync_push_profiles, sync_patch_profile); removing it would change those
-- RPCs' return types and could break the apps' profile sync. It is always
-- false from now on (trigger below), whoever writes it.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

-------------------------------------------------------------------------------
-- 1. The profile flag stays false.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio_private.drop_primary_plugins()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    NEW.uses_primary_plugins := false;
    RETURN NEW;
END;
$$;

REVOKE ALL ON FUNCTION tivio_private.drop_primary_plugins() FROM PUBLIC;

DROP TRIGGER IF EXISTS drop_primary_plugins ON public.profiles;
CREATE TRIGGER drop_primary_plugins
    BEFORE INSERT OR UPDATE ON public.profiles
    FOR EACH ROW
    WHEN (NEW.uses_primary_plugins)
    EXECUTE FUNCTION tivio_private.drop_primary_plugins();

UPDATE public.profiles SET uses_primary_plugins = false WHERE uses_primary_plugins;

-------------------------------------------------------------------------------
-- 2. The sync RPC. Apps that still call it get "function not found".
-------------------------------------------------------------------------------
DROP FUNCTION IF EXISTS public.sync_push_plugins(jsonb, integer, text);
DROP FUNCTION IF EXISTS public.sync_push_plugins(jsonb, integer);

-------------------------------------------------------------------------------
-- 3. Functions that read or wrote the table, without it. Bodies copied from
--    their last definition (delete_profile_scoped_data: migration 24; the
--    others: baseline, with the search_path of migration 4 and, for the
--    restore, the setting of migration 7); only the plugins parts are gone.
--    A restore ignores the plugins section of an older account backup.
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
end;
$function$;

CREATE OR REPLACE FUNCTION public.get_sync_overview() RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
  DECLARE
    v_user_id uuid := get_sync_owner();
    v_result jsonb;
  BEGIN
    SELECT jsonb_build_object(
      'addons', COALESCE((
        SELECT jsonb_object_agg(profile_id::text, cnt)
        FROM (SELECT profile_id, count(*)::int as cnt FROM addons WHERE user_id = v_user_id GROUP BY profile_id) t
      ), '{}'::jsonb),
      'library_items', COALESCE((
        SELECT jsonb_object_agg(profile_id::text, cnt)
        FROM (SELECT profile_id, count(*)::int as cnt FROM library_items WHERE user_id = v_user_id GROUP BY profile_id) t
      ), '{}'::jsonb),
      'watch_progress', COALESCE((
        SELECT jsonb_object_agg(profile_id::text, cnt)
        FROM (SELECT profile_id, count(DISTINCT content_id)::int as cnt FROM watch_progress WHERE user_id = v_user_id GROUP BY profile_id)
  t
      ), '{}'::jsonb),
      'watched_items', COALESCE((
        SELECT jsonb_object_agg(profile_id::text, cnt)
        FROM (SELECT profile_id, count(DISTINCT content_id)::int as cnt FROM watched_items WHERE user_id = v_user_id GROUP BY profile_id) t
      ), '{}'::jsonb),
      'profiles', COALESCE((
        SELECT jsonb_object_agg(profile_index::text, jsonb_build_object('name', name, 'color', avatar_color_hex))
        FROM profiles WHERE user_id = v_user_id
      ), '{}'::jsonb)
    ) INTO v_result;
    RETURN v_result;
  END; $$;

CREATE OR REPLACE FUNCTION public.sync_export_account_backup() RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
DECLARE
    v_owner uuid;
    v_data jsonb;
BEGIN
    v_owner := public.get_sync_owner();

    IF v_owner IS NULL THEN
        RAISE EXCEPTION 'Not authenticated' USING ERRCODE = '28000';
    END IF;

    v_data := jsonb_build_object(
        'profiles', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_index), '[]'::jsonb)
            FROM (
                SELECT
                    profile_index,
                    profile_id,
                    name,
                    avatar_color_hex,
                    uses_primary_addons,
                    avatar_id,
                    avatar_url,
                    created_at,
                    updated_at
                FROM public.profiles
                WHERE user_id = v_owner
                ORDER BY profile_index
            ) AS src
        ),
        'addons', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.sort_order, src.created_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    url,
                    name,
                    enabled,
                    sort_order,
                    created_at,
                    updated_at
                FROM public.addons
                WHERE user_id = v_owner
                ORDER BY profile_id, sort_order, created_at
            ) AS src
        ),
        'library_items', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.added_at DESC, src.created_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    name,
                    poster,
                    poster_shape,
                    background,
                    description,
                    release_info,
                    imdb_rating,
                    genres,
                    addon_base_url,
                    added_at,
                    created_at,
                    updated_at
                FROM public.library_items
                WHERE user_id = v_owner
                ORDER BY profile_id, added_at DESC, created_at
            ) AS src
        ),
        'watch_progress', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.last_watched DESC, src.progress_key), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    video_id,
                    season,
                    episode,
                    position,
                    duration,
                    last_watched,
                    progress_key
                FROM public.watch_progress
                WHERE user_id = v_owner
                ORDER BY profile_id, last_watched DESC, progress_key
            ) AS src
        ),
        'watched_items', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.watched_at DESC, src.content_id), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    title,
                    season,
                    episode,
                    watched_at,
                    created_at
                FROM public.watched_items
                WHERE user_id = v_owner
                ORDER BY profile_id, watched_at DESC, content_id
            ) AS src
        ),
        'profile_settings_blobs', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.platform, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    platform,
                    settings_json,
                    created_at,
                    updated_at
                FROM public.profile_settings_blobs
                WHERE user_id = v_owner
                ORDER BY profile_id, platform, updated_at
            ) AS src
        ),
        'home_catalog_settings', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.platform, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    platform,
                    settings_json,
                    updated_at
                FROM public.home_catalog_settings
                WHERE user_id = v_owner
                ORDER BY profile_id, platform, updated_at
            ) AS src
        ),
        'collections', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    collections_json,
                    created_at,
                    updated_at
                FROM public.collections
                WHERE user_id = v_owner
                ORDER BY profile_id, updated_at
            ) AS src
        ),
        'profile_tracker_settings', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.tracker), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    tracker,
                    enabled_statuses,
                    row_order,
                    send_progress,
                    updated_at
                FROM public.profile_tracker_settings
                WHERE user_id = v_owner
                ORDER BY profile_id, tracker
            ) AS src
        )
    );

    RETURN jsonb_build_object(
        'format', 'nuvio_account_backup',
        'version', 1,
        'scope', 'account',
        'exported_at', to_jsonb(now()),
        'sensitive_data_excluded', jsonb_build_array(
            'auth_sessions',
            'linked_devices',
            'profile_pin_hashes',
            'tracker_tokens',
            'provider_credentials',
            'audit_logs',
            'login_sessions'
        ),
        'counts', jsonb_build_object(
            'profiles', jsonb_array_length(v_data->'profiles'),
            'addons', jsonb_array_length(v_data->'addons'),
            'library_items', jsonb_array_length(v_data->'library_items'),
            'watch_progress', jsonb_array_length(v_data->'watch_progress'),
            'watched_items', jsonb_array_length(v_data->'watched_items'),
            'profile_settings_blobs', jsonb_array_length(v_data->'profile_settings_blobs'),
            'home_catalog_settings', jsonb_array_length(v_data->'home_catalog_settings'),
            'collections', jsonb_array_length(v_data->'collections'),
            'profile_tracker_settings', jsonb_array_length(v_data->'profile_tracker_settings')
        ),
        'data', v_data
    );
END;
$$;

CREATE OR REPLACE FUNCTION public.sync_restore_account_backup(p_backup jsonb, p_mode text DEFAULT 'replace'::text) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    SET tivio.skip_profile_defaults = 'on'
    AS $_$
DECLARE
    v_owner uuid;
    v_mode text;
    v_version integer;
    v_data jsonb;
    v_key text;
    v_counts jsonb;
BEGIN
    v_owner := public.get_sync_owner();

    IF v_owner IS NULL THEN
        RAISE EXCEPTION 'Not authenticated' USING ERRCODE = '28000';
    END IF;

    v_mode := lower(COALESCE(NULLIF(btrim(p_mode), ''), 'replace'));

    IF v_mode <> 'replace' THEN
        RAISE EXCEPTION 'Unsupported restore mode: %. Only replace is supported.', v_mode
            USING ERRCODE = '22023';
    END IF;

    IF p_backup IS NULL OR jsonb_typeof(p_backup) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'Invalid Nuvio backup file' USING ERRCODE = '22023';
    END IF;

    IF p_backup->>'format' IS DISTINCT FROM 'nuvio_account_backup' THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup format' USING ERRCODE = '22023';
    END IF;

    IF COALESCE(p_backup->>'version', '') !~ '^[0-9]+$' THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup version' USING ERRCODE = '22023';
    END IF;

    v_version := (p_backup->>'version')::integer;

    IF v_version <> 1 THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup version: %', v_version
            USING ERRCODE = '22023';
    END IF;

    v_data := COALESCE(p_backup->'data', '{}'::jsonb);

    IF jsonb_typeof(v_data) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'Invalid Nuvio backup data' USING ERRCODE = '22023';
    END IF;

    FOREACH v_key IN ARRAY ARRAY[
        'profiles',
        'addons',
        'library_items',
        'watch_progress',
        'watched_items',
        'profile_settings_blobs',
        'home_catalog_settings',
        'collections',
        'profile_tracker_settings'
    ]
    LOOP
        IF v_data ? v_key AND jsonb_typeof(v_data->v_key) IS DISTINCT FROM 'array' THEN
            RAISE EXCEPTION 'Invalid Nuvio backup data section: %', v_key
                USING ERRCODE = '22023';
        END IF;
    END LOOP;

    INSERT INTO public.watch_progress_events (
        user_id,
        profile_id,
        operation,
        progress_key,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched
    )
    SELECT
        user_id,
        profile_id,
        'delete',
        progress_key,
        content_id,
        content_type,
        COALESCE(video_id, ''),
        season,
        episode,
        COALESCE(position, 0),
        COALESCE(duration, 0),
        COALESCE(last_watched, 0)
    FROM public.watch_progress
    WHERE user_id = v_owner;

    INSERT INTO public.watched_item_events (
        user_id,
        profile_id,
        operation,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at
    )
    SELECT
        user_id,
        profile_id,
        'delete',
        content_id,
        content_type,
        COALESCE(title, ''),
        season,
        episode,
        COALESCE(watched_at, 0)
    FROM public.watched_items
    WHERE user_id = v_owner;

    DELETE FROM public.profile_tracker_settings WHERE user_id = v_owner;
    DELETE FROM public.home_catalog_settings WHERE user_id = v_owner;
    DELETE FROM public.profile_settings_blobs WHERE user_id = v_owner;
    DELETE FROM public.collections WHERE user_id = v_owner;
    DELETE FROM public.library_items WHERE user_id = v_owner;
    DELETE FROM public.watch_progress WHERE user_id = v_owner;
    DELETE FROM public.watched_items WHERE user_id = v_owner;
    DELETE FROM public.addons WHERE user_id = v_owner;
    DELETE FROM public.profiles WHERE user_id = v_owner;

    INSERT INTO public.profiles (
        user_id,
        profile_index,
        profile_id,
        name,
        avatar_color_hex,
        uses_primary_addons,
        avatar_id,
        avatar_url,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_index', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, NULLIF(item.value->>'profile_index', '')::integer, 1),
        COALESCE(item.value->>'name', ''),
        COALESCE(NULLIF(item.value->>'avatar_color_hex', ''), '#1E88E5'),
        CASE
            WHEN COALESCE(NULLIF(item.value->>'profile_index', '')::integer, 1) = 1 THEN false
            ELSE COALESCE((item.value->>'uses_primary_addons')::boolean, false)
        END,
        avatar.id,
        NULLIF(item.value->>'avatar_url', ''),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profiles', '[]'::jsonb)) AS item(value)
    LEFT JOIN public.avatar_catalog AS avatar
        ON avatar.id = NULLIF(item.value->>'avatar_id', '')
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.addons (
        user_id,
        profile_id,
        url,
        name,
        enabled,
        sort_order,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'url', ''),
        NULLIF(item.value->>'name', ''),
        COALESCE((item.value->>'enabled')::boolean, true),
        COALESCE(NULLIF(item.value->>'sort_order', '')::integer, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'addons', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'url', '') IS NOT NULL;


    INSERT INTO public.library_items (
        user_id,
        profile_id,
        content_id,
        content_type,
        name,
        poster,
        poster_shape,
        background,
        description,
        release_info,
        imdb_rating,
        genres,
        addon_base_url,
        added_at,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        NULLIF(item.value->>'content_type', ''),
        COALESCE(item.value->>'name', ''),
        NULLIF(item.value->>'poster', ''),
        COALESCE(NULLIF(item.value->>'poster_shape', ''), 'POSTER'),
        NULLIF(item.value->>'background', ''),
        NULLIF(item.value->>'description', ''),
        NULLIF(item.value->>'release_info', ''),
        NULLIF(item.value->>'imdb_rating', '')::real,
        CASE
            WHEN jsonb_typeof(item.value->'genres') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'genres'))
            ELSE '{}'::text[]
        END,
        NULLIF(item.value->>'addon_base_url', ''),
        COALESCE(NULLIF(item.value->>'added_at', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'library_items', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL
        AND NULLIF(item.value->>'content_type', '') IS NOT NULL;

    INSERT INTO public.watch_progress (
        user_id,
        profile_id,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched,
        progress_key
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        NULLIF(item.value->>'content_type', ''),
        COALESCE(item.value->>'video_id', ''),
        NULLIF(item.value->>'season', '')::integer,
        NULLIF(item.value->>'episode', '')::integer,
        COALESCE(NULLIF(item.value->>'position', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'duration', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'last_watched', '')::bigint, 0),
        NULLIF(item.value->>'progress_key', '')
    FROM jsonb_array_elements(COALESCE(v_data->'watch_progress', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL
        AND NULLIF(item.value->>'content_type', '') IS NOT NULL
        AND NULLIF(item.value->>'progress_key', '') IS NOT NULL;

    INSERT INTO public.watched_items (
        user_id,
        profile_id,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at,
        created_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        COALESCE(NULLIF(item.value->>'content_type', ''), 'movie'),
        COALESCE(item.value->>'title', ''),
        NULLIF(item.value->>'season', '')::integer,
        NULLIF(item.value->>'episode', '')::integer,
        COALESCE(NULLIF(item.value->>'watched_at', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'watched_items', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL;

    INSERT INTO public.profile_settings_blobs (
        user_id,
        profile_id,
        platform,
        settings_json,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'platform', ''), 'tv'),
        CASE
            WHEN item.value ? 'settings_json' AND jsonb_typeof(item.value->'settings_json') <> 'null'
                THEN item.value->'settings_json'
            ELSE '{}'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profile_settings_blobs', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.home_catalog_settings (
        user_id,
        profile_id,
        platform,
        settings_json,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'platform', ''), 'tv'),
        CASE
            WHEN item.value ? 'settings_json' AND jsonb_typeof(item.value->'settings_json') <> 'null'
                THEN item.value->'settings_json'
            ELSE '{}'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'home_catalog_settings', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.collections (
        user_id,
        profile_id,
        collections_json,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        CASE
            WHEN jsonb_typeof(item.value->'collections_json') = 'array'
                THEN item.value->'collections_json'
            ELSE '[]'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'collections', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.profile_tracker_settings (
        user_id,
        profile_id,
        tracker,
        enabled_statuses,
        row_order,
        send_progress,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'tracker', ''),
        CASE
            WHEN jsonb_typeof(item.value->'enabled_statuses') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'enabled_statuses'))
            ELSE '{}'::text[]
        END,
        CASE
            WHEN jsonb_typeof(item.value->'row_order') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'row_order'))
            ELSE '{}'::text[]
        END,
        COALESCE((item.value->>'send_progress')::boolean, true),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profile_tracker_settings', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'tracker', '') IS NOT NULL;

    INSERT INTO public.watch_progress_events (
        user_id,
        profile_id,
        operation,
        progress_key,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched
    )
    SELECT
        user_id,
        profile_id,
        'upsert',
        progress_key,
        content_id,
        content_type,
        COALESCE(video_id, ''),
        season,
        episode,
        COALESCE(position, 0),
        COALESCE(duration, 0),
        COALESCE(last_watched, 0)
    FROM public.watch_progress
    WHERE user_id = v_owner;

    INSERT INTO public.watched_item_events (
        user_id,
        profile_id,
        operation,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at
    )
    SELECT
        user_id,
        profile_id,
        'upsert',
        content_id,
        content_type,
        COALESCE(title, ''),
        season,
        episode,
        COALESCE(watched_at, 0)
    FROM public.watched_items
    WHERE user_id = v_owner;

    v_counts := jsonb_build_object(
        'profiles', (SELECT COUNT(*) FROM public.profiles WHERE user_id = v_owner),
        'addons', (SELECT COUNT(*) FROM public.addons WHERE user_id = v_owner),
        'library_items', (SELECT COUNT(*) FROM public.library_items WHERE user_id = v_owner),
        'watch_progress', (SELECT COUNT(*) FROM public.watch_progress WHERE user_id = v_owner),
        'watched_items', (SELECT COUNT(*) FROM public.watched_items WHERE user_id = v_owner),
        'profile_settings_blobs', (SELECT COUNT(*) FROM public.profile_settings_blobs WHERE user_id = v_owner),
        'home_catalog_settings', (SELECT COUNT(*) FROM public.home_catalog_settings WHERE user_id = v_owner),
        'collections', (SELECT COUNT(*) FROM public.collections WHERE user_id = v_owner),
        'profile_tracker_settings', (SELECT COUNT(*) FROM public.profile_tracker_settings WHERE user_id = v_owner)
    );

    RETURN jsonb_build_object(
        'restored_at', to_jsonb(now()),
        'mode', v_mode,
        'counts', v_counts,
        'sensitive_data_excluded', COALESCE(p_backup->'sensitive_data_excluded', '[]'::jsonb)
    );
END;
$_$;

-------------------------------------------------------------------------------
-- 4. The table, with its policy, trigger, indexes, foreign key and grants.
-------------------------------------------------------------------------------
DROP TABLE IF EXISTS public.plugins;

-------------------------------------------------------------------------------
-- 5. Audit entries of plugin pushes; the surface no longer exists.
-------------------------------------------------------------------------------
DELETE FROM public.sync_push_audit_logs WHERE surface = 'plugins';
ALTER TABLE public.sync_push_audit_logs
    DROP CONSTRAINT IF EXISTS sync_push_audit_logs_surface_check;
ALTER TABLE public.sync_push_audit_logs
    ADD CONSTRAINT sync_push_audit_logs_surface_check
    CHECK (surface = ANY (ARRAY['addons'::text, 'profile_settings'::text]));

NOTIFY pgrst, 'reload schema';

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000026')
ON CONFLICT (version) DO NOTHING;

COMMIT;
